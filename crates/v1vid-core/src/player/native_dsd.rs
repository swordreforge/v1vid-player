//! Native DSD over PipeWire: profile switching, passthrough setup and streaming.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};
use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{
    Object as PodObject, Property as PodProperty, Value as PodValue, ValueArray,
};
use pipewire::spa::utils::Id as SpaId;
use serde_json::Value as JsonValue;
use spa::pod::Pod;

use crate::decode::dsd::{DsdLayout, DsdRawSource, open_raw_with_layout};
use crate::decode::dsd_convert;
use crate::error::{Error, Result};
use crate::hardware_volume::HardwareVolume;
use crate::model::{DsdMode, PlayerState, Track};

use crate::player::PlayerCommand;
use crate::player::cpu::{isolated_cpus, pin_current_thread};
use crate::player::playback::Flow;
use crate::player::state::Shared;

struct NativeAudioGuard {
    active: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    converted: Arc<AtomicBool>,
    hardware: Arc<Mutex<Option<HardwareVolume>>>,
    state: Arc<Mutex<PlayerState>>,
    output_card: Arc<AtomicU32>,
    output_device: Arc<Mutex<Option<String>>>,
    output_epoch: Arc<AtomicU64>,
}

impl Drop for NativeAudioGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        self.playing.store(false, Ordering::Release);
        self.converted.store(false, Ordering::Release);
        if let Ok(mut hardware) = self.hardware.lock() {
            *hardware = None;
        }
        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = None;
        }
        // The card profile was restored above; re-resolve the sink so the PCM
        // stream (and its hardware mixer) go back to the current default, not
        // the DSD sink.
        crate::player::refresh_output_info(&self.output_card, &self.output_device);
        self.output_epoch.fetch_add(1, Ordering::Relaxed);
    }
}

/// What the native path changed on the shared card.
///
/// Written to disk *before* the change, so a daemon that is killed mid-switch
/// can put the device back on its next start. The card profile and the sink's
/// `PortConfig` are graph-wide settings: a leftover `pro-audio` profile with a
/// `passthrough` node makes every application on that card silent, and it
/// outlives both the daemon and the session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DeviceJournal {
    /// `pactl` card name.
    card: Option<String>,
    /// Profile to restore. `None` only when the card profile could not be read.
    profile: Option<String>,
    default_sink: Option<String>,
    sink_node: u64,
}

const JOURNAL_FILE: &str = "native-dsd-restore.json";

/// Blocks the producer may run ahead of the passthrough callback.
///
/// The callback must never wait for a file read or a conversion, so the work
/// happens on its own thread and this channel absorbs the jitter. At 16 KB per
/// block a full buffer is a few seconds of DSD.
const BLOCKS_BUFFERED: usize = 512;
/// Blocks read before the stream starts, so the first callbacks do not underrun.
const BLOCKS_PREFILL: usize = 32;

/// How long the passthrough link may take to come up before the attempt is
/// treated as failed. A silent "playing" state is worse than the FIR reader.
const START_DEADLINE: Duration = Duration::from_secs(6);

fn journal_path() -> Option<PathBuf> {
    let dir = crate::paths::data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    Some(dir.join(JOURNAL_FILE))
}

fn write_journal(journal: &DeviceJournal) -> Option<PathBuf> {
    let path = journal_path()?;
    let text = serde_json::to_vec(journal).ok()?;
    match std::fs::write(&path, text) {
        Ok(()) => Some(path),
        Err(error) => {
            tracing::warn!("native DSD journal: {error}");
            None
        }
    }
}

/// Puts back the profile and the node mode recorded in `journal`.
///
/// Both steps are ordinary `pactl`/`pw-cli` calls on purpose: they must work
/// while this process is tearing down a PipeWire graph that may itself be
/// stuck, and while a *previous* process is gone.
fn undo_device_change(journal: &DeviceJournal) {
    // Re-applying the profile recreates the card's nodes, which is also the
    // only reliable way to drop a `PortConfig=passthrough` the node kept: a
    // plain `set-param` to `dsp` fails with EIO on a node the ALSA device
    // refuses to reconfigure. The node id is only needed when the profile could
    // not be read at all.
    if let (Some(card), Some(profile)) = (&journal.card, &journal.profile) {
        if let Err(error) = set_card_profile(card, profile) {
            tracing::warn!("restore DSD card profile: {error}");
        }
        thread::sleep(Duration::from_millis(150));
    } else if journal.sink_node != 0
        && let Err(error) = set_port_config(journal.sink_node, "Input", "dsp", true)
    {
        tracing::warn!("restore DSD sink PortConfig: {error}");
    }

    if let Some(sink) = &journal.default_sink
        && let Err(error) = set_default_sink(sink)
    {
        tracing::warn!("restore default sink: {error}");
    }
}

/// Repairs a device switch a previous process did not finish.
///
/// Called once at player startup: nothing else in the session records that the
/// card is in the DSD profile, so without this a daemon killed during native
/// playback leaves the whole card silent until it is re-plugged.
pub fn recover_leftover() {
    let Some(path) = journal_path() else {
        return;
    };
    let Ok(text) = std::fs::read(&path) else {
        return;
    };
    let journal: DeviceJournal = match serde_json::from_slice(&text) {
        Ok(journal) => journal,
        Err(error) => {
            tracing::warn!("native DSD journal unreadable: {error}");
            let _ = std::fs::remove_file(&path);
            return;
        }
    };

    tracing::warn!(
        "native DSD left the output switched (card {:?}, profile {:?}); restoring",
        journal.card,
        journal.profile
    );
    undo_device_change(&journal);
    let _ = std::fs::remove_file(&path);
}

struct NativeSetup {
    sink_node: u64,
    sink_port: u64,
    positions: Vec<u32>,
    card: Option<String>,
    /// Profile to put back, `Some` whenever the card profile could be read.
    /// Re-applying it also drops a `PortConfig=passthrough` on the card's nodes.
    restore_profile: Option<String>,
    previous_sink: Option<String>,
    hardware: Option<HardwareVolume>,
    journal: Option<PathBuf>,
    restored: bool,
}

impl NativeSetup {
    /// Undoes the device change. Idempotent, and safe to call before the
    /// PipeWire objects are dropped: a blocked roundtrip during teardown must
    /// never keep the card in the DSD profile.
    fn restore(&mut self) {
        if self.restored {
            return;
        }

        self.restored = true;

        let journal = DeviceJournal {
            card: self.card.clone(),
            profile: self.restore_profile.clone(),
            default_sink: self.previous_sink.clone(),
            sink_node: self.sink_node,
        };

        undo_device_change(&journal);

        if let Some(path) = self.journal.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for NativeSetup {
    fn drop(&mut self) {
        self.restore();
    }
}

/// One item from the producer thread.
enum Chunk {
    Data(Vec<u8>),
    Eof,
    Error(String),
}

/// Reads the file (and converts it, for an over-limit file) off the audio
/// thread, so the passthrough callback only copies bytes.
fn spawn_source(
    mut source: Box<dyn DsdRawSource>,
    stop: Arc<AtomicBool>,
) -> (Receiver<Chunk>, Sender<u64>, thread::JoinHandle<()>) {
    let (blocks, block_rx) = bounded::<Chunk>(BLOCKS_BUFFERED);
    let (seek, seek_rx) = unbounded::<u64>();

    let handle = thread::spawn(move || {
        loop {
            while let Ok(position) = seek_rx.try_recv() {
                if let Err(error) = source.seek(position) {
                    let _ = blocks.send(Chunk::Error(format!("native DSD seek: {error}")));
                    return;
                }
            }

            if stop.load(Ordering::Acquire) {
                return;
            }

            match source.next_block() {
                Ok(Some(block)) => {
                    // A full buffer is back-pressure: the callback drains it at
                    // playback speed. A closed channel means the stream is gone.
                    if blocks.send(Chunk::Data(block)).is_err() {
                        return;
                    }
                }
                Ok(None) => {
                    let _ = blocks.send(Chunk::Eof);

                    // Stay alive for a seek back into the file instead of
                    // closing the channel: the player may seek after the end.
                    loop {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }

                        match seek_rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(position) => {
                                if let Err(error) = source.seek(position) {
                                    let _ = blocks
                                        .send(Chunk::Error(format!("native DSD seek: {error}")));
                                    return;
                                }
                                break;
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
                Err(error) => {
                    let _ = blocks.send(Chunk::Error(format!("native DSD read: {error}")));
                    return;
                }
            }
        }
    });

    (block_rx, seek, handle)
}

struct NativeDsdState {
    /// `None` once the stream is torn down, which also unblocks the producer.
    blocks: Option<Receiver<Chunk>>,
    seek: Sender<u64>,
    track: Arc<Track>,
    channels: usize,
    frame_rate: u32,
    buffer: Vec<u8>,
    buffer_offset: usize,
    frames_done: u64,
    paused: bool,
    started: bool,
    /// The link can stay in `negotiating` forever when the DAC refuses the DSD
    /// rate. Without a deadline the track would look like it is playing while
    /// nothing reaches the device, and the card would stay in the DSD profile.
    start_deadline: Instant,
    setup_ready: Arc<AtomicBool>,
    setup_error: Arc<Mutex<Option<String>>>,
    result: Option<Flow>,
    error: Option<String>,
    rx: Receiver<PlayerCommand>,
    shared: Shared,
}

pub(super) fn play_native_dsd(
    track: &Arc<Track>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    let mode = shared.dsd_mode();
    if mode == DsdMode::Pcm {
        return Ok(None);
    }
    if mode == DsdMode::Dop {
        tracing::warn!("DSD DoP is only implemented for WASAPI; using FIR PCM");
        shared.note_output("DoP 仅在 Windows 可用；已转 PCM");
        return Ok(None);
    }

    // Native DSD negotiates its own rate through the passthrough link; a
    // forced graph rate from a previous PCM track would fight it.
    shared.clear_clock_force();

    let path = Path::new(track.media());
    let (raw_source, header) = match open_raw_with_layout(path) {
        Ok(value) => value,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    // A device's advertised DSD rate is a *range*, not a capability: PipeWire
    // repeats what ALSA claims, and that is routinely wider than what the USB
    // transport or the DAC actually plays. The ceiling is the user's, and both
    // `auto` and `native` obey it, so an over-limit file never touches the card.
    let limit = shared.dsd_max();
    let multiple = header.sample_rate / 44_100;

    // Over the ceiling there is exactly one alternative to PCM: re-modulate the
    // stream down to the mainstream rate and pass *that* through. It is opt-in
    // because the modulator is measurably worse than PCM at the top octave.
    let convert = exceeds_limit(header.sample_rate, limit)
        && shared.dsd_convert()
        && dsd_convert::TARGET_MULTIPLE <= limit;

    if exceeds_limit(header.sample_rate, limit) && !convert {
        let notice = format!("DSD{multiple} 超过上限 DSD{limit}，已转 PCM");

        if mode == DsdMode::Native {
            return Err(Error::Audio(notice));
        }

        tracing::warn!("native DSD skipped: DSD{multiple} above the DSD{limit} ceiling");
        shared.note_output(notice);
        return Ok(None);
    }

    let (reader, layout) = match open_native_source(raw_source, header, convert) {
        Ok(source) => source,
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
        playing: shared.native_playing.clone(),
        converted: shared.native_converted.clone(),
        hardware: shared.hardware.clone(),
        state: shared.state.clone(),
        output_card: shared.output_card.clone(),
        output_device: shared.output_device.clone(),
        output_epoch: shared.output_epoch.clone(),
    };

    if convert {
        let target = layout.sample_rate / 44_100;
        shared.note_output(format!("DSD{multiple} → DSD{target}（转换版，非直通）"));
        audio_guard.converted.store(true, Ordering::Release);
    }
    // Set before the release wait: the output thread watches this flag to drop
    // its PCM links, which is what frees the sink for the passthrough stream.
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

    let setup = match native_setup(&layout) {
        Ok(setup) => setup,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    // Only now is the output really playing DSD: the release handshake above
    // already marked the transition, but the stream is not native until the
    // passthrough link is up.
    shared.set_hardware(setup.hardware.clone());

    // The file read and, for a converted stream, the whole decimation and
    // re-modulation run on their own thread. Doing that in the passthrough
    // callback is what made the converted path stutter: one 16 KB block is
    // several milliseconds of audio, and a cache miss there is an xrun.
    let stop = Arc::new(AtomicBool::new(false));
    let (blocks, seek, producer) = spawn_source(reader, stop.clone());

    let prefill = Instant::now();
    while blocks.len() < BLOCKS_PREFILL && prefill.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
    }

    let outcome = native_play(
        track.clone(),
        (blocks, seek, stop, producer),
        &layout,
        setup,
        rx,
        shared,
    );

    // A failed attempt must not cost the user the track: in `Auto` the FIR
    // reader plays it instead. `Native` was an explicit request, so it reports
    // the failure instead of silently changing the sound.
    if let Err(error) = &outcome
        && mode != DsdMode::Native
    {
        tracing::warn!("native DSD failed ({error}); using FIR PCM");
        return Ok(None);
    }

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

/// Opens one PipeWire object on the native DSD path.
///
/// Every step here answers the same way when it fails: log once and fall back
/// to the PCM path, because a missing daemon or an exclusive-capable sink that
/// went away is a normal "not available" answer, not a playback error. Keeping
/// that in one place also keeps the warn! messages uniform.
fn try_native<T, E: std::fmt::Display>(what: &str, result: std::result::Result<T, E>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::warn!("native DSD {what}: {error}");
            None
        }
    }
}

fn native_play(
    track: Arc<Track>,
    (blocks, seek, stop, producer): (
        Receiver<Chunk>,
        Sender<u64>,
        Arc<AtomicBool>,
        thread::JoinHandle<()>,
    ),
    header: &DsdLayout,
    mut setup: NativeSetup,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    pw::init();

    let Some(mainloop) = try_native("mainloop", pw::main_loop::MainLoopRc::new(None)) else {
        return Ok(None);
    };

    let Some(context) = try_native("context", pw::context::ContextRc::new(&mainloop, None)) else {
        return Ok(None);
    };

    let Some(core) = try_native("connect", context.connect_rc(None)) else {
        return Ok(None);
    };

    let Some(stream) = try_native(
        "stream",
        pw::stream::StreamBox::new(
            &core,
            "v1vid-dsd",
            properties! {
                *pw::keys::MEDIA_TYPE => "Audio",
                *pw::keys::MEDIA_ROLE => "Music",
                *pw::keys::MEDIA_CATEGORY => "Playback",
                *pw::keys::AUDIO_CHANNELS => "2",
                "node.name" => "v1vid-dsd",
                "application.name" => "v1vid",
                "application.process.id" => std::process::id().to_string(),
                "node.autoconnect" => "false",
                "target.object" => setup.sink_node.to_string(),
                "item.node.supports-encoded-fmts" => "true",
                "node.exclusive" => "true",
            },
        ),
    ) else {
        return Ok(None);
    };

    let setup_ready = Arc::new(AtomicBool::new(false));
    let setup_error = Arc::new(Mutex::new(None));
    let cancel_setup = Arc::new(AtomicBool::new(false));

    let state = Arc::new(Mutex::new(NativeDsdState {
        blocks: Some(blocks.clone()),
        seek,
        track,
        channels: header.channels,
        frame_rate: header.sample_rate / 32,
        buffer: Vec::new(),
        buffer_offset: 0,
        frames_done: 0,
        paused: false,
        started: false,
        start_deadline: Instant::now() + START_DEADLINE,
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
            if !pinned.swap(true, Ordering::Relaxed) && pin_current_thread(pin_cpus) {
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
                        let Some(blocks) = state.blocks.as_ref() else {
                            break;
                        };

                        match blocks.try_recv() {
                            Ok(Chunk::Data(block)) => {
                                state.buffer = block;
                                state.buffer_offset = 0;
                            }
                            Ok(Chunk::Eof) => {
                                state.result = Some(Flow::Done { tail: Vec::new() });
                                break;
                            }
                            Ok(Chunk::Error(error)) => {
                                state.error = Some(error);
                                break;
                            }
                            // Underrun: the producer is behind (or the stream is
                            // closing). Play silence for the rest of the period
                            // instead of stalling the audio thread.
                            Err(_) => break,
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
                    position_ms.saturating_mul(state.shared.rate() as u64) / 1000,
                    Ordering::Relaxed,
                );
            }

            let chunk = output.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = length as _;
        })
        .register();

    let Some(listener) = try_native("listener", listener) else {
        return Ok(None);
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
        if let Ok(mut state) = timer_state.lock()
            && native_tick(&mut state)
        {
            timer_loop.quit();
        }
    });

    let timer_result = timer.update_timer(
        Some(Duration::from_millis(20)),
        Some(Duration::from_millis(20)),
    );
    if try_native("timer", timer_result.into_result()).is_none() {
        return Ok(None);
    }

    mainloop.run();

    // Put the device back *before* tearing the graph down: dropping a stream
    // whose link never negotiated can block, and the card must not stay in the
    // DSD profile while that happens.
    setup.restore();

    drop(timer);
    drop(listener);

    // Stop the producer: dropping the receiver unblocks it if it was waiting on
    // a full channel, and the flag covers the rest.
    stop.store(true, Ordering::Release);
    if let Ok(mut guard) = state.lock() {
        guard.blocks = None;
    }
    drop(blocks);
    cancel_setup.store(true, Ordering::Release);
    // The setup helper can be parked inside `pw-link` on a link the DAC never
    // accepts. Waiting for it forever would keep the player in native mode
    // after a stop, so give it a moment and then let it finish on its own.
    let join_deadline = Instant::now() + Duration::from_millis(500);
    while !setup_thread.is_finished() && Instant::now() < join_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if setup_thread.is_finished() {
        let _ = setup_thread.join();
    }

    let producer_deadline = Instant::now() + Duration::from_millis(500);
    while !producer.is_finished() && Instant::now() < producer_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    if producer.is_finished() {
        let _ = producer.join();
    }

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

/// One timer tick of the native stream: start it once the port link is up,
/// drain the control channel, and report whether the loop should quit.
///
/// The PipeWire main loop is not an argument: the timer callback quits it, so
/// this stays a state machine that can be driven without a graph.
fn native_tick(state: &mut NativeDsdState) -> bool {
    if state.result.is_some() || state.error.is_some() {
        return true;
    }

    if let Ok(mut error) = state.setup_error.lock()
        && let Some(error) = error.take()
    {
        state.error = Some(error);
        return true;
    }

    if !state.started && state.setup_ready.load(Ordering::Acquire) {
        let track = state.track.clone();
        state.shared.begin_native(&track);
        state.shared.native_playing.store(true, Ordering::Release);
        state.started = true;
    }

    if !state.started && Instant::now() >= state.start_deadline {
        state.error = Some("native DSD link did not start".into());
        return true;
    }

    while let Ok(command) = state.rx.try_recv() {
        if !apply_command(state, command) {
            break;
        }
    }

    state.result.is_some() || state.error.is_some()
}

/// Applies one control command. Returns whether the tick should keep draining
/// the channel: a failed seek stops it, like the `break` it replaces.
fn apply_command(state: &mut NativeDsdState, command: PlayerCommand) -> bool {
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
            if state.seek.send(position_ms).is_err() {
                state.error = Some("native DSD seek: producer stopped".into());
                return false;
            }

            // Drop whatever was queued for the old position so the new one
            // starts clean; the producer refills from the seek point.
            if let Some(blocks) = state.blocks.as_ref() {
                while blocks.try_recv().is_ok() {}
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
        PlayerCommand::ReplaceQueue { .. } => {}
    }

    true
}

/// Opens the stream the passthrough will send.
///
/// When `convert` is set the file is re-modulated down to the mainstream rate,
/// so both the reported layout and the bytes change; `native_setup` must see the
/// target rate, not the file's.
fn open_native_source(
    source: Box<dyn DsdRawSource>,
    file: DsdLayout,
    convert: bool,
) -> Result<(Box<dyn DsdRawSource>, DsdLayout)> {
    if convert {
        return dsd_convert::convert_source(source, file, dsd_convert::TARGET_MULTIPLE)?
            .ok_or_else(|| Error::Audio("DSD conversion was not applied".into()));
    }

    Ok((source, file))
}

fn native_setup(header: &DsdLayout) -> Result<NativeSetup> {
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
        card: Some(card.clone()),
        restore_profile: Some(previous_profile.clone()),
        previous_sink,
        hardware: None,
        journal: None,
        restored: false,
    };

    // Record the change before making it: a kill between these two lines is
    // exactly the case that leaves the card unusable.
    setup.journal = write_journal(&DeviceJournal {
        card: Some(card.clone()),
        profile: setup.restore_profile.clone(),
        default_sink: setup.previous_sink.clone(),
        sink_node: if switched_profile { 0 } else { current_sink },
    });

    if switched_profile {
        set_card_profile(&card, "pro-audio")?;
        thread::sleep(Duration::from_millis(300));
    }

    let (sink_node, _) = find_dsd_sink_retry(rate, header.channels, 15)?;
    setup.sink_node = sink_node;

    if switched_profile && setup.journal.is_some() {
        // The node id only exists after the profile switch; record it for the
        // last-resort restore path.
        setup.journal = write_journal(&DeviceJournal {
            card: Some(card),
            profile: setup.restore_profile.clone(),
            default_sink: setup.previous_sink.clone(),
            sink_node,
        });
    }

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

fn set_default_sink(sink: &str) -> Result<()> {
    let output = Command::new("pactl")
        .args(["set-default-sink", sink])
        .output()?;

    if !output.status.success() {
        return Err(Error::Audio(format!(
            "set default sink {sink}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(())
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

/// Whether a DSD source sits above the configured ceiling.
///
/// Every DSD rate the readers accept is an exact multiple of 44.1 kHz, so the
/// comparison happens in those units instead of in Hz.
fn exceeds_limit(sample_rate: u32, limit: u32) -> bool {
    sample_rate / 44_100 > limit
}

/// Whether this process's PCM stream still holds the sink.
///
/// The node outlives the disconnect (`node.pause-on-idle = false`), and other
/// v1vid instances use the same node name, so match the process id and ask
/// whether that node is still running.
fn pcm_stream_present() -> bool {
    let pid = std::process::id().to_string();

    pw_dump()
        .ok()
        .and_then(|dump| {
            dump.as_array().map(|objects| {
                objects.iter().any(|object| {
                    object["type"] == "PipeWire:Interface:Node"
                        && object["info"]["props"]["node.name"] == "v1vid"
                        && object["info"]["props"]["application.process.id"] == pid.as_str()
                        && object["info"]["state"] == "running"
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

/// Drives `native_tick` without PipeWire: the state machine only needs a raw
/// DSD reader, a control channel and the shared state, and the quit decision is
/// the return value instead of `MainLoopRc::quit`.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::dsd::open_raw;
    use crate::model::{LoopMode, PlaybackStatus};
    use crossbeam_channel::{Receiver, Sender, unbounded};

    /// 0.1 s of DSD64 per channel. Written here rather than taken from
    /// `testdata/`, which is gitignored and absent on a fresh checkout.
    fn write_dff(path: &Path) -> DsdLayout {
        let rate = 2_822_400u32;
        let channels = 2u16;
        let channel_bytes = 35_280usize;

        let mut prop = Vec::new();
        prop.extend_from_slice(b"SND ");
        prop.extend_from_slice(b"FS  ");
        prop.extend_from_slice(&4u64.to_be_bytes());
        prop.extend_from_slice(&rate.to_be_bytes());
        prop.extend_from_slice(b"CHNL");
        prop.extend_from_slice(&2u64.to_be_bytes());
        prop.extend_from_slice(&channels.to_be_bytes());
        prop.extend_from_slice(b"CMPR");
        prop.extend_from_slice(&4u64.to_be_bytes());
        prop.extend_from_slice(b"DSD ");

        let data_len = (channel_bytes * usize::from(channels)) as u64;
        let mut form = Vec::new();
        form.extend_from_slice(b"FRM8");
        form.extend_from_slice(&0u64.to_be_bytes());
        form.extend_from_slice(b"DSD ");
        form.extend_from_slice(b"PROP");
        form.extend_from_slice(&(prop.len() as u64).to_be_bytes());
        form.extend_from_slice(&prop);
        form.extend_from_slice(b"DSD ");
        form.extend_from_slice(&data_len.to_be_bytes());
        // 0x69 is DSD silence, so a reader that decodes this hears nothing.
        form.resize(form.len() + data_len as usize, 0x69);

        let form_size = (form.len() - 12) as u64;
        form[4..12].copy_from_slice(&form_size.to_be_bytes());
        std::fs::write(path, form).unwrap();

        DsdLayout {
            channels: usize::from(channels),
            sample_rate: rate,
        }
    }

    fn state(name: &str, rx: Receiver<PlayerCommand>) -> NativeDsdState {
        let dir =
            std::env::temp_dir().join(format!("v1vid-native-dsd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.dff");
        let layout = write_dff(&path);
        let (_block_tx, block_rx) = unbounded::<Chunk>();
        let (seek_tx, _seek_rx) = unbounded::<u64>();

        NativeDsdState {
            blocks: Some(block_rx),
            seek: seek_tx,
            track: Arc::new(Track {
                path: path.display().to_string(),
                ..Track::default()
            }),
            channels: layout.channels,
            frame_rate: layout.sample_rate / 32,
            buffer: Vec::new(),
            buffer_offset: 0,
            frames_done: 0,
            paused: false,
            started: false,
            start_deadline: Instant::now() + START_DEADLINE,
            setup_ready: Arc::new(AtomicBool::new(false)),
            setup_error: Arc::new(Mutex::new(None)),
            result: None,
            error: None,
            rx,
            shared: Shared::for_test(),
        }
    }

    fn harness(name: &str) -> (NativeDsdState, Sender<PlayerCommand>) {
        let (tx, rx) = unbounded();
        (state(name, rx), tx)
    }

    /// Same state, plus the receiving end of the producer's seek channel, so a
    /// test can check what the player asked it to do.
    fn harness_with_seeks(name: &str) -> (NativeDsdState, Sender<PlayerCommand>, Receiver<u64>) {
        let (tx, rx) = unbounded();
        let (seek_tx, seek_rx) = unbounded::<u64>();
        let mut stream = state(name, rx);
        stream.seek = seek_tx;

        (stream, tx, seek_rx)
    }

    #[test]
    fn the_producer_serves_blocks_and_seeks() {
        let dir =
            std::env::temp_dir().join(format!("v1vid-native-producer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.dff");
        let layout = write_dff(&path);

        let stop = Arc::new(AtomicBool::new(false));
        let (blocks, seek, producer) = spawn_source(open_raw(&path).unwrap(), stop.clone());

        // The whole file arrives, then an explicit end-of-stream marker.
        let expected = 35_280 * layout.channels;
        let mut bytes = 0;
        loop {
            match blocks.recv_timeout(Duration::from_secs(2)) {
                Ok(Chunk::Data(block)) => bytes += block.len(),
                Ok(Chunk::Eof) => break,
                Ok(Chunk::Error(error)) => panic!("{error}"),
                Err(error) => panic!("producer stalled: {error}"),
            }
        }
        assert_eq!(bytes, expected, "every byte reaches the callback");

        // A seek is served by the same thread, from the new position.
        seek.send(50).unwrap();
        let mut after = 0;
        loop {
            match blocks.recv_timeout(Duration::from_secs(2)) {
                Ok(Chunk::Data(block)) => after += block.len(),
                Ok(Chunk::Eof) => break,
                Ok(Chunk::Error(error)) => panic!("{error}"),
                Err(error) => panic!("producer stalled after seek: {error}"),
            }
        }
        assert!(after < expected, "a seek drops what it passed ({after})");
        assert!(after > 0, "but still has audio after it");

        stop.store(true, Ordering::Release);
        let _ = producer.join();
    }

    #[test]
    fn a_finished_or_failed_stream_quits_at_once() {
        let (mut done, _tx) = harness("done");
        done.result = Some(Flow::Stop);
        assert!(native_tick(&mut done), "a pending flow ends the loop");

        let (mut failed, _tx) = harness("failed");
        failed.error = Some("stream died".into());
        assert!(native_tick(&mut failed), "an error ends the loop");
    }

    #[test]
    fn a_setup_failure_becomes_a_stream_error() {
        let (mut stream, _tx) = harness("setup-error");
        *stream.setup_error.lock().unwrap() = Some("link timeout".into());

        assert!(native_tick(&mut stream));
        assert_eq!(stream.error.as_deref(), Some("link timeout"));
    }

    #[test]
    fn the_ceiling_gates_every_supported_rate() {
        // DSD512 is the case that made this necessary: PipeWire advertises up to
        // 3072000 (a range, not a capability), the DAC played noise, and the
        // default ceiling must keep it out of the passthrough path.
        assert!(exceeds_limit(22_579_200, 256), "DSD512 above DSD256");
        assert!(exceeds_limit(45_158_400, 512), "DSD1024 above DSD512");
        assert!(!exceeds_limit(22_579_200, 512), "DSD512 at its own ceiling");
        assert!(!exceeds_limit(11_289_600, 256), "DSD256 at its own ceiling");
        assert!(!exceeds_limit(2_822_400, 64), "DSD64 at its own ceiling");
        assert!(exceeds_limit(5_644_800, 64), "DSD128 above DSD64");
    }

    #[test]
    fn a_link_that_never_starts_ends_the_attempt() {
        let (mut stream, _tx) = harness("start-deadline");
        stream.start_deadline = Instant::now() - Duration::from_millis(1);

        assert!(
            native_tick(&mut stream),
            "a link that never starts must not keep playback in native mode"
        );
        assert!(stream.error.is_some());
        assert!(!stream.started);
    }

    #[test]
    fn the_stream_starts_only_once_the_ports_are_linked() {
        let (mut stream, _tx) = harness("start");

        native_tick(&mut stream);
        assert!(!stream.started, "setup has not reported ready yet");

        stream.setup_ready.store(true, Ordering::Release);
        assert!(
            !native_tick(&mut stream),
            "starting is not a reason to quit"
        );
        assert!(stream.started);

        let state = stream.shared.state.lock().unwrap();
        assert_eq!(state.status, PlaybackStatus::Playing);
        assert_eq!(
            state.track.as_ref().map(|track| track.path.clone()),
            Some(stream.track.path.clone())
        );
    }

    #[test]
    fn stop_and_shutdown_end_the_tick() {
        let (mut stream, tx) = harness("stop");
        tx.send(PlayerCommand::Stop).unwrap();
        assert!(native_tick(&mut stream));
        assert!(matches!(stream.result, Some(Flow::Stop)));

        let (mut stream, tx) = harness("shutdown");
        tx.send(PlayerCommand::Shutdown).unwrap();
        assert!(native_tick(&mut stream));
        assert!(matches!(stream.result, Some(Flow::Shutdown)));
    }

    #[test]
    fn a_seek_repositions_without_quitting() {
        let (mut stream, tx, seeks) = harness_with_seeks("seek");
        let frame_rate = stream.frame_rate;

        tx.send(PlayerCommand::Seek(50)).unwrap();
        assert!(!native_tick(&mut stream), "a seek keeps the stream alive");
        assert_eq!(
            seeks.try_recv(),
            Ok(50),
            "the seek must reach the producer thread"
        );

        assert_eq!(stream.frames_done, 50 * frame_rate as u64 / 1000);
        assert!(stream.buffer.is_empty());
        assert_eq!(stream.buffer_offset, 0);
        assert!(stream.error.is_none());
        assert_eq!(
            stream.shared.position.load(Ordering::Relaxed),
            50 * 48_000 / 1000
        );
    }

    #[test]
    fn pause_and_resume_drive_the_shared_state() {
        let (mut stream, tx) = harness("pause");

        tx.send(PlayerCommand::Pause).unwrap();
        native_tick(&mut stream);
        assert!(stream.paused);
        assert!(stream.shared.paused.load(Ordering::Relaxed));

        tx.send(PlayerCommand::Resume).unwrap();
        native_tick(&mut stream);
        assert!(!stream.paused);
        assert!(!stream.shared.paused.load(Ordering::Relaxed));
    }

    #[test]
    fn loop_and_volume_commands_reach_the_shared_state() {
        let (mut stream, tx) = harness("settings");

        tx.send(PlayerCommand::SetLoop(LoopMode::All)).unwrap();
        tx.send(PlayerCommand::SetVolume(0.25)).unwrap();
        assert!(!native_tick(&mut stream));

        assert_eq!(
            stream.shared.loop_mode.load(Ordering::Relaxed),
            LoopMode::All.as_u8()
        );
        assert_eq!(
            stream.shared.volume.load(Ordering::Relaxed),
            0.25f32.to_bits()
        );
    }
}
