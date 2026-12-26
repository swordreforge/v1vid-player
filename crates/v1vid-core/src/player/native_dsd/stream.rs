//! Native DSD passthrough stream lifecycle and PipeWire callback state.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};
use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use spa::pod::Pod;

use crate::decode::dsd::{DsdLayout, DsdRawSource};
use crate::decode::dsd_convert;
use crate::error::{Error, Result};
use crate::model::Track;

use crate::player::PlayerCommand;
use crate::player::cpu::{isolated_cpus, pin_current_thread};
use crate::player::playback::Flow;
use crate::player::state::Shared;

use super::device::{
    NativeSetup, build_dsd_format, find_stream_dsd_port, find_stream_node_id, link_ports,
    set_port_config,
};
use super::{BLOCKS_BUFFERED, START_DEADLINE};

/// One item from the producer thread.
pub(super) enum Chunk {
    Data(Vec<u8>),
    Eof,
    Error(String),
}

/// Reads the file (and converts it, for an over-limit file) off the audio
/// thread, so the passthrough callback only copies bytes.
pub(super) fn spawn_source(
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

pub(super) struct NativeDsdState {
    /// `None` once the stream is torn down, which also unblocks the producer.
    pub(super) blocks: Option<Receiver<Chunk>>,
    pub(super) seek: Sender<u64>,
    pub(super) track: Arc<Track>,
    pub(super) channels: usize,
    pub(super) frame_rate: u32,
    pub(super) buffer: Vec<u8>,
    pub(super) buffer_offset: usize,
    pub(super) frames_done: u64,
    pub(super) paused: bool,
    pub(super) started: bool,
    /// The link can stay in `negotiating` forever when the DAC refuses the DSD
    /// rate. Without a deadline the track would look like it is playing while
    /// nothing reaches the device, and the card would stay in the DSD profile.
    pub(super) start_deadline: Instant,
    pub(super) setup_ready: Arc<AtomicBool>,
    pub(super) setup_error: Arc<Mutex<Option<String>>>,
    pub(super) result: Option<Flow>,
    pub(super) error: Option<String>,
    pub(super) rx: Receiver<PlayerCommand>,
    pub(super) shared: Shared,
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

pub(super) fn native_play(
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
pub(super) fn native_tick(state: &mut NativeDsdState) -> bool {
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
pub(super) fn open_native_source(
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
