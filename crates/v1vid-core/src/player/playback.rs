//! Decoder loop, gapless playback, crossfade mixing and seek handling.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crossbeam_channel::Receiver;
use rtrb::Producer;

use crate::error::Result;
#[cfg(windows)]
use crate::model::DsdMode;
use crate::model::{ReplayGainMode, Track};
use crate::replaygain;

use crate::decode::Reader;
#[cfg(windows)]
use crate::hardware_volume::HardwareVolume;
use crate::player::PlayerCommand;
use crate::player::mix::{crossfade_mix, pending_frames, push_blocking, push_limited, ring_limit};
#[cfg(target_os = "linux")]
use crate::player::native_dsd::play_native_dsd;
use crate::player::queue::QueueState;
use crate::player::state::Shared;

pub(super) enum Flow {
    Done {
        tail: Vec<f32>,
    },
    NextTrack,
    PreviousTrack,
    JumpTo(usize),
    Load(Arc<Track>),
    PlayQueue {
        tracks: Vec<Arc<Track>>,
        index: usize,
    },
    Stop,
    Shutdown,
}

struct Pending {
    track: Arc<Track>,
    tail: Vec<f32>,
    auto: bool,
}

/// Stops only after the audio already queued has been heard. A plain `stop()`
/// flushes the ring, and with a multi-second decoder prefetch that cuts the
/// current track short.
fn finish_after_buffer(producer: &Producer<f32>, shared: &Shared) {
    let buffered = pending_frames(producer);
    if buffered == 0 {
        shared.stop();
    } else {
        shared.schedule_finish(buffered);
    }
}

/// Whether starting `track` may have to reconnect the output (rate or format
/// change) and therefore must wait for the previous track's buffered tail.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn track_needs_stream_switch(track: &Track, shared: &Shared) -> bool {
    #[cfg(target_os = "linux")]
    if native_candidate(track) && shared.dsd_mode() != crate::model::DsdMode::Pcm {
        // Native DSD takes over the output device and clears clock forcing.
        return true;
    }

    #[cfg(windows)]
    if dop_candidate(track, shared)
        && let Some(source_rate) = track.sample_rate
        && let Some(dop_rate) = crate::platform::format::dop_rate(source_rate)
    {
        if shared.dop_is_active()
            && shared.rate() == dop_rate
            && shared.requested_rate.load(Ordering::Relaxed) == dop_rate
        {
            return false;
        }
        return true;
    }

    let Some(source_rate) = track.sample_rate else {
        return false;
    };
    // DSD PCM output is the FIR path's fixed 176.4 kHz, not the native bit
    // clock stored on the track row.
    let source_rate = if crate::variant::is_dsd(track) {
        176_400
    } else {
        source_rate
    };
    let target = shared.target_rate(source_rate);
    target != shared.rate() || shared.requested_rate.load(Ordering::Relaxed) != target
}

fn wait_command(command: PlayerCommand, shared: &Shared) -> Option<Flow> {
    match command {
        PlayerCommand::Stop => Some(Flow::Stop),
        PlayerCommand::Next => Some(Flow::NextTrack),
        PlayerCommand::Previous => Some(Flow::PreviousTrack),
        PlayerCommand::JumpTo(index) => Some(Flow::JumpTo(index)),
        PlayerCommand::PlayQueue { tracks, index } => Some(Flow::PlayQueue { tracks, index }),
        PlayerCommand::Load { track } => Some(Flow::Load(track)),
        PlayerCommand::Shutdown => Some(Flow::Shutdown),
        PlayerCommand::Pause => {
            shared.pause();
            None
        }
        PlayerCommand::Resume | PlayerCommand::Play => {
            shared.resume();
            None
        }
        PlayerCommand::SetLoop(mode) => {
            shared.set_loop(mode);
            None
        }
        PlayerCommand::SetVolume(volume) => {
            shared.set_volume(volume);
            None
        }
        // A seek only applies to a playing track; this transition wait has no
        // reader for the incoming track yet.
        PlayerCommand::Seek(_) | PlayerCommand::ReplaceQueue { .. } => None,
    }
}

/// Lets the previous track's buffered tail (including a held crossfade tail)
/// play out at its own rate before the next track reconnects the output.
fn drain_before_switch(
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
    tail: &mut Vec<f32>,
) -> Result<Option<Flow>> {
    let mut offset = 0usize;
    loop {
        if offset < tail.len() {
            let limit = ring_limit(shared.rate());
            let remaining = push_limited(producer, &tail[offset..], limit);
            offset = tail.len() - remaining.len();
        }

        if let Ok(command) = rx.try_recv()
            && let Some(flow) = wait_command(command, shared)
        {
            return Ok(Some(flow));
        }

        if offset >= tail.len() && pending_frames(producer) == 0 {
            tail.clear();
            return Ok(None);
        }

        let delay = if shared.paused.load(Ordering::Relaxed) {
            5
        } else {
            2
        };
        thread::sleep(Duration::from_millis(delay));
    }
}

/// What the decode loop does next: start a track, wait for a command, or stop.
enum Step {
    /// Boxed: a `Track` is ~400 bytes and a `Step` is produced once per track,
    /// so the allocation is cheaper than widening every `Step` on the stack.
    Track(Box<Pending>),
    Idle,
    Shutdown,
}

impl Step {
    fn track(pending: Pending) -> Self {
        Self::Track(Box::new(pending))
    }
}

fn pending(track: Arc<Track>) -> Pending {
    Pending {
        track,
        tail: Vec::new(),
        auto: false,
    }
}

pub(super) fn run_decoder(
    rx: Receiver<PlayerCommand>,
    mut producer: Producer<f32>,
    shared: Shared,
) {
    let mut queue = QueueState::default();
    let mut pending: Option<Pending> = None;

    loop {
        let step = match pending.take() {
            Some(next) => play_next(next, &mut queue, &mut producer, &rx, &shared),
            None => match rx.recv() {
                Ok(command) => idle_command(command, &mut queue, &shared),
                // The player was dropped; nothing can arrive any more.
                Err(_) => Step::Shutdown,
            },
        };

        match step {
            Step::Track(next) => pending = Some(*next),
            Step::Idle => {}
            Step::Shutdown => return,
        }
    }
}

/// Plays one queued track and decides which one follows it.
fn play_next(
    next: Pending,
    queue: &mut QueueState,
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Step {
    let Pending { track, tail, auto } = next;

    if let Some(error) = track.invalid_reference_error() {
        tracing::warn!("play {}: {error}", track.path);
        shared.stop();
        return Step::Idle;
    }

    if !auto {
        shared.begin(&track);
    }

    let (len, index) = queue.info();
    shared.set_queue_info(len, index, auto);
    shared.mirror_queue(&queue.tracks);

    match play_file(&track, producer, rx, shared, auto, tail) {
        Ok(flow) => after_flow(flow, queue, producer, shared, rx),
        Err(error) => {
            tracing::warn!("play {}: {error}", track.path);

            // A decode error ends this track, but the PCM decoded so far is
            // still in the ring and has not been heard. Treat it like EOF so
            // the buffer plays out instead of `begin()` flushing it and
            // cutting the track short.
            after_eof(Vec::new(), queue, producer, shared, rx)
        }
    }
}

/// Maps the flow a finished track reported onto the next queue action.
fn after_flow(
    flow: Flow,
    queue: &mut QueueState,
    producer: &mut Producer<f32>,
    shared: &Shared,
    rx: &Receiver<PlayerCommand>,
) -> Step {
    match flow {
        Flow::Done { tail } => after_eof(tail, queue, producer, shared, rx),
        Flow::NextTrack => next_or_stop(queue, shared),
        Flow::PreviousTrack => previous_or_stop(queue, shared),
        Flow::JumpTo(index) => queue
            .jump(index)
            .map_or(Step::Idle, |track| Step::track(pending(track))),
        Flow::Load(track) => {
            queue.set_single(track.clone());
            Step::track(pending(track))
        }
        Flow::PlayQueue { tracks, index } => {
            queue.set(tracks, index);
            queue
                .current()
                .cloned()
                .map_or(Step::Idle, |track| Step::track(pending(track)))
        }
        Flow::Stop => {
            shared.stop();
            Step::Idle
        }
        Flow::Shutdown => Step::Shutdown,
    }
}

/// End of a track (or of its decode): hand the tail to the next crossfade,
/// advance the queue, or let the ring drain and stop.
fn after_eof(
    tail: Vec<f32>,
    queue: &mut QueueState,
    producer: &mut Producer<f32>,
    shared: &Shared,
    rx: &Receiver<PlayerCommand>,
) -> Step {
    let crossfade = !tail.is_empty() && shared.crossfade_frames() > 0;

    match queue.advance_on_eof(shared.loop_mode()) {
        Some(next) if crossfade => Step::track(Pending {
            track: next,
            tail,
            auto: true,
        }),
        Some(next) => {
            push_blocking(producer, &tail, ring_limit(shared.rate()), rx);
            Step::track(Pending {
                track: next,
                tail: Vec::new(),
                auto: true,
            })
        }
        None => {
            push_blocking(producer, &tail, ring_limit(shared.rate()), rx);
            finish_after_buffer(producer, shared);
            Step::Idle
        }
    }
}

fn next_or_stop(queue: &mut QueueState, shared: &Shared) -> Step {
    match queue.next(shared.loop_mode()) {
        Some(track) => Step::track(pending(track)),
        None => {
            shared.stop();
            Step::Idle
        }
    }
}

fn previous_or_stop(queue: &mut QueueState, shared: &Shared) -> Step {
    match queue.previous(shared.loop_mode()) {
        Some(track) => Step::track(pending(track)),
        None => {
            shared.stop();
            Step::Idle
        }
    }
}

/// A command that arrives while no track is playing.
fn idle_command(command: PlayerCommand, queue: &mut QueueState, shared: &Shared) -> Step {
    match command {
        PlayerCommand::Load { track } => {
            queue.set_single(track.clone());
            Step::track(pending(track))
        }
        PlayerCommand::PlayQueue { tracks, index } => {
            queue.set(tracks, index);
            queue
                .current()
                .cloned()
                .map_or(Step::Idle, |track| Step::track(pending(track)))
        }
        PlayerCommand::ReplaceQueue { tracks, index } => {
            queue.replace(tracks, index);
            shared.mirror_queue(&queue.tracks);
            let (len, index) = queue.info();
            shared.set_queue_info(len, index, false);
            Step::Idle
        }
        PlayerCommand::Play => match queue.current().cloned() {
            Some(track) => Step::track(pending(track)),
            None => {
                shared.stop();
                Step::Idle
            }
        },
        PlayerCommand::Next => next_or_stop(queue, shared),
        PlayerCommand::Previous => previous_or_stop(queue, shared),
        PlayerCommand::JumpTo(index) => queue
            .jump(index)
            .map_or(Step::Idle, |track| Step::track(pending(track))),
        PlayerCommand::SetLoop(mode) => {
            shared.set_loop(mode);
            Step::Idle
        }
        // A seek only applies to a playing track; `play_file` owns that path.
        PlayerCommand::Seek(_) => Step::Idle,
        PlayerCommand::Pause => {
            shared.pause();
            Step::Idle
        }
        PlayerCommand::Resume => {
            shared.resume();
            Step::Idle
        }
        PlayerCommand::Stop => {
            shared.stop();
            Step::Idle
        }
        PlayerCommand::SetVolume(volume) => {
            shared.set_volume(volume);
            Step::Idle
        }
        PlayerCommand::Shutdown => Step::Shutdown,
    }
}

struct PlaybackContext<'a> {
    track: &'a Arc<Track>,
    fade_start_frame: usize,
    hold_enabled: bool,
    decoded_frames: usize,
    tail_hold: Vec<f32>,
    started: bool,
    replaygain_mode: ReplayGainMode,
    replaygain_target_lufs: f32,
    replaygain_gain: f32,
}

impl PlaybackContext<'_> {
    /// The track's ReplayGain multiplier, recomputed only when the mode or
    /// target changes instead of calling `powf` on every decoded block.
    fn replaygain_gain(&mut self, shared: &Shared) -> f32 {
        let mode = shared.replaygain_mode();
        let target = shared.replaygain_target_lufs();
        if mode != self.replaygain_mode || target.to_bits() != self.replaygain_target_lufs.to_bits()
        {
            self.replaygain_mode = mode;
            self.replaygain_target_lufs = target;
            self.replaygain_gain = replaygain::gain_for_track(self.track, mode, target);
        }
        if shared.bypassing() {
            1.0
        } else {
            self.replaygain_gain
        }
    }
}

/// Whether a track may use the native DSD passthrough.
///
/// Only whole files qualify: passthrough streams the file from its first
/// block, so a CUE span of a DSD file has to stay on the PCM path where its
/// start and end are honoured.
#[cfg(any(target_os = "linux", windows))]
fn is_wavpack_dsd_track(track: &Track) -> bool {
    let path = Path::new(track.media());
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("wv"))
        && (crate::variant::is_dsd(track) || crate::decode::wavpack::probe_dsd(path).is_some())
}

#[cfg(target_os = "linux")]
fn native_candidate(track: &Track) -> bool {
    if track.cue_span().is_some() {
        return false;
    }
    let path = Path::new(track.media());
    let wavpack_dsd = is_wavpack_dsd_track(track);
    let extension_matches = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("dsf") || value.eq_ignore_ascii_case("dff") || wavpack_dsd
        });
    extension_matches && track.channels.is_none_or(|channels| channels <= 2)
}

/// Whether this track should use DoP at all: whole DSD files while the user
/// selected `DsdMode::Dop`.
#[cfg(windows)]
fn dop_candidate(track: &Track, shared: &Shared) -> bool {
    if shared.dsd_mode() != DsdMode::Dop || track.cue_span().is_some() {
        return false;
    }

    let wavpack_dsd = is_wavpack_dsd_track(track);
    Path::new(track.media())
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("dsf") || value.eq_ignore_ascii_case("dff") || wavpack_dsd
        })
        && track.channels.is_none_or(|channels| channels <= 2)
}

/// Opens a whole DSD file for DoP, but only after the output accepted the DoP
/// rate. A rejected rate leaves the normal FIR-to-PCM reader as the caller's
/// fallback.
///
/// PCM and DoP samples cannot share the ring: a transition in either direction
/// flushes it first. DoP-to-DoP keeps the ring, so same-rate DSD albums stay
/// gapless apart from the packer's marker phase restarting at the new file.
#[cfg(windows)]
fn try_dop(track: &Track, shared: &Shared) -> Option<Reader> {
    if !dop_candidate(track, shared) {
        return None;
    }

    let path = Path::new(track.media());
    let reader = match Reader::open_dop(path) {
        Ok(reader) => reader,
        Err(error) => {
            tracing::warn!("DoP unavailable: {error}");
            shared.note_output("DoP 不可用；已转 PCM");
            return None;
        }
    };

    let rate = reader.rate();
    let was_active = shared.dop_is_active();
    let was_rate = shared.rate();
    if !was_active {
        shared.flush();
    }
    shared.set_dop_active(true);
    let actual = shared.sync_output_rate(rate);

    if !shared.dop_is_active() || actual != rate {
        // The backend may already have cleared the flag on its fallback, so
        // `was_active` is what says whether the ring still holds DoP words.
        if was_active {
            shared.flush();
        }
        shared.set_dop_active(false);
        shared.note_output(format!("DoP 在 {rate} Hz 不可用，已回退 PCM"));
        tracing::warn!("DoP at {rate} Hz rejected by the output; using FIR PCM");
        return None;
    }

    // The rate handshake only rebuilds when the rate actually changes. At the
    // same rate a PCM client still has the wrong format for DoP, so ask for a
    // rebuild before any DoP sample is queued. DoP-to-DoP keeps the client.
    if was_rate == rate && !was_active {
        shared.reconfigure_output();

        // The forced rebuild may have rejected DoP even though the rate was
        // already right; the backend then falls back to shared 48 kHz.
        if !shared.dop_is_active() {
            shared.set_dop_active(false);
            shared.note_output(format!("DoP 在 {rate} Hz 不可用，已回退 PCM"));
            tracing::warn!("DoP at {rate} Hz rejected on format rebuild; using FIR PCM");
            return None;
        }
    }

    shared.set_hardware(HardwareVolume::open_default());
    Some(reader)
}

/// A reader plus the output rate the track will run at.
struct Opened {
    reader: Reader,
    rate: u32,
    /// The stream rate differed from the previous track's, so nothing may be
    /// crossfaded into this one (the ring still holds frames of the old rate).
    rate_changed: bool,
}

/// Opens the track and settles the output rate before a single frame is decoded.
///
/// `fixed48` keeps the old pipeline, `follow`/`bitperfect` take the track's own
/// rate, and DoP has already negotiated its PCM rate through `try_dop` and must
/// not be resampled.
fn open_reader(track: &Track, shared: &Shared) -> Result<Opened> {
    let previous_rate = shared.rate();
    #[cfg(windows)]
    let was_dop = shared.dop_is_active();

    #[cfg(windows)]
    let mut reader = match try_dop(track, shared) {
        Some(reader) => reader,
        None => {
            // Leaving DoP still has DoP words in the ring; drain them before
            // the processor starts applying DSP again.
            if shared.dop_is_active() {
                shared.flush();
            }
            shared.set_dop_active(false);
            Reader::open_span(Path::new(track.media()), track.cue_span())?
        }
    };
    #[cfg(not(windows))]
    let mut reader = Reader::open_span(Path::new(track.media()), track.cue_span())?;

    shared.set_source_bits(reader.output_bits());

    let rate = if reader.is_dop() {
        reader.rate()
    } else {
        let target_rate = shared.target_rate(reader.rate());
        reader.set_target_rate(target_rate);
        let rate = shared.sync_output_rate(target_rate);
        if rate != target_rate {
            reader.set_target_rate(rate);
        }
        rate
    };

    // Leaving DoP at an unchanged rate also swaps the client format; make the
    // backend rebuild before the first PCM block enters a DoP stream.
    #[cfg(windows)]
    if was_dop && !shared.dop_is_active() && rate == previous_rate {
        shared.reconfigure_output();
    }

    Ok(Opened {
        reader,
        rate,
        rate_changed: rate != previous_rate,
    })
}

/// The per-track state the decoder loop carries between chunks. `rate` is the
/// output rate, not the source rate, because the fade position is in frames.
fn start_context<'a>(
    track: &'a Arc<Track>,
    rate: u32,
    auto: bool,
    incoming_tail: &[f32],
    shared: &Shared,
) -> PlaybackContext<'a> {
    // Crossfade mixes two signals, which is not bit-perfect by definition.
    let fade_frames = if shared.bypassing() {
        0
    } else {
        shared.crossfade_frames()
    };
    let duration_frames = ((track.duration_ms as usize).saturating_mul(rate as usize)) / 1000;
    let hold_enabled =
        fade_frames > 0 && (duration_frames > fade_frames || !incoming_tail.is_empty());

    tracing::debug!(
        "play_file title={} auto={} tail_frames={} fade_frames={} duration_frames={}",
        track.title,
        auto,
        incoming_tail.len() / 2,
        fade_frames,
        duration_frames
    );

    let replaygain_mode = shared.replaygain_mode();
    let replaygain_target_lufs = shared.replaygain_target_lufs();
    let replaygain_gain =
        replaygain::gain_for_track(track, replaygain_mode, replaygain_target_lufs);
    let tail_capacity = if hold_enabled { fade_frames * 2 } else { 0 };

    PlaybackContext {
        track,
        fade_start_frame: duration_frames.saturating_sub(fade_frames),
        hold_enabled,
        decoded_frames: 0,
        tail_hold: Vec::with_capacity(tail_capacity),
        started: !auto,
        replaygain_mode,
        replaygain_target_lufs,
        replaygain_gain,
    }
}

/// Mixes the tail of the previous track into the head of this one.
fn crossfade_head(
    incoming_tail: &[f32],
    reader: &mut Reader,
    ctx: &mut PlaybackContext<'_>,
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    let wanted_frames = incoming_tail.len() / 2;
    let (mut head, mut remainder) = decode_head(reader, wanted_frames)?;

    let rg_gain = ctx.replaygain_gain(shared);
    if (rg_gain - 1.0).abs() > 1e-6 {
        for sample in &mut head {
            *sample *= rg_gain;
        }
    }
    ctx.decoded_frames = head.len() / 2;

    let mixed = crossfade_mix(incoming_tail, &head);
    if !mixed.is_empty() {
        if !ctx.started {
            shared.advance_to(ctx.track, pending_frames(producer));
            ctx.started = true;
        }

        match push_pcm(producer, &mixed, reader, rx, shared)? {
            PushOutcome::Complete => {}
            PushOutcome::Seeked => {
                ctx.tail_hold.clear();
                ctx.decoded_frames = shared.position_frames() as usize;
                ctx.started = true;
            }
            PushOutcome::Flow(flow) => return Ok(Some(flow)),
        }
    }

    if !remainder.is_empty()
        && let Some(flow) = process_pcm(&mut remainder, ctx, producer, reader, rx, shared)?
    {
        return Ok(Some(flow));
    }

    Ok(None)
}

/// Applies one control command. `Some(flow)` ends the track; `None` means the
/// loop should keep going.
fn apply_command(
    command: PlayerCommand,
    reader: &mut Reader,
    ctx: &mut PlaybackContext<'_>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    match command {
        PlayerCommand::Stop => return Ok(Some(Flow::Stop)),
        PlayerCommand::Next => return Ok(Some(Flow::NextTrack)),
        PlayerCommand::Previous => return Ok(Some(Flow::PreviousTrack)),
        PlayerCommand::JumpTo(index) => return Ok(Some(Flow::JumpTo(index))),
        PlayerCommand::PlayQueue { tracks, index } => {
            return Ok(Some(Flow::PlayQueue { tracks, index }));
        }
        PlayerCommand::Load { track } => return Ok(Some(Flow::Load(track))),
        PlayerCommand::Shutdown => return Ok(Some(Flow::Shutdown)),
        PlayerCommand::Seek(position_ms) => {
            seek_to(reader, position_ms, shared)?;
            ctx.tail_hold.clear();
            ctx.decoded_frames = shared.position_frames() as usize;
            ctx.started = true;
        }
        // `pause`/`resume` are idempotent, so the paused and running branches
        // share this handler instead of spelling the commands out twice.
        PlayerCommand::Pause => shared.pause(),
        PlayerCommand::Resume | PlayerCommand::Play => shared.resume(),
        PlayerCommand::SetLoop(mode) => shared.set_loop(mode),
        PlayerCommand::SetVolume(volume) => shared.set_volume(volume),
        // Only sent to a stopped decoder; ignored if a race arrives mid-track.
        PlayerCommand::ReplaceQueue { .. } => {}
    }

    Ok(None)
}

/// Decodes until the track ends or a command ends it. While paused the loop
/// only polls the control channel, which is what keeps a paused track from
/// spinning the decoder.
fn decode_loop(
    reader: &mut Reader,
    ctx: &mut PlaybackContext<'_>,
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Flow> {
    loop {
        if shared.paused.load(Ordering::Relaxed) {
            match rx.try_recv() {
                Ok(command) => {
                    if let Some(flow) = apply_command(command, reader, ctx, shared)? {
                        return Ok(flow);
                    }
                }
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
            continue;
        }

        if let Ok(command) = rx.try_recv() {
            if let Some(flow) = apply_command(command, reader, ctx, shared)? {
                return Ok(flow);
            }
            continue;
        }

        let Some(mut decoded) = reader.next_audio()? else {
            let mut tail_pcm = reader.finish_audio();
            if !tail_pcm.is_empty()
                && let Some(flow) = process_pcm(&mut tail_pcm, ctx, producer, reader, rx, shared)?
            {
                return Ok(flow);
            }

            tracing::debug!(
                "done title={} decoded_frames={} tail_frames={}",
                ctx.track.title,
                ctx.decoded_frames,
                ctx.tail_hold.len() / 2
            );
            return Ok(Flow::Done {
                tail: std::mem::take(&mut ctx.tail_hold),
            });
        };

        if let Some(flow) = process_pcm(&mut decoded.samples, ctx, producer, reader, rx, shared)? {
            return Ok(flow);
        }
    }
}

fn play_file(
    track: &Arc<Track>,
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
    auto: bool,
    incoming_tail: Vec<f32>,
) -> Result<Flow> {
    let mut incoming_tail = incoming_tail;
    if auto
        && (pending_frames(producer) > 0 || !incoming_tail.is_empty())
        && track_needs_stream_switch(track, shared)
        && let Some(flow) = drain_before_switch(producer, rx, shared, &mut incoming_tail)?
    {
        return Ok(flow);
    }

    #[cfg(target_os = "linux")]
    if native_candidate(track)
        && let Some(flow) = play_native_dsd(track, rx, shared)?
    {
        return Ok(flow);
    }

    let Opened {
        mut reader,
        rate,
        rate_changed,
    } = open_reader(track, shared)?;

    // A rate change cannot be crossfaded: the ring holds frames of the old rate
    // and was flushed when the stream reconnected, so the transition becomes a
    // cut. DoP words cannot be mixed with anything either.
    if reader.is_dop() || rate_changed {
        incoming_tail.clear();
    }

    let mut ctx = start_context(track, rate, auto, &incoming_tail, shared);

    if !incoming_tail.is_empty()
        && let Some(flow) =
            crossfade_head(&incoming_tail, &mut reader, &mut ctx, producer, rx, shared)?
    {
        return Ok(flow);
    }

    decode_loop(&mut reader, &mut ctx, producer, rx, shared)
}

fn process_pcm(
    pcm: &mut [f32],
    ctx: &mut PlaybackContext<'_>,
    producer: &mut Producer<f32>,
    reader: &mut Reader,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    if pcm.is_empty() {
        return Ok(None);
    }

    let rg_gain = ctx.replaygain_gain(shared);
    if (rg_gain - 1.0).abs() > 1e-6 {
        for sample in pcm.iter_mut() {
            *sample *= rg_gain;
        }
    }
    let pcm: &[f32] = pcm;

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
    let limit = ring_limit(shared.rate());
    let mut remaining = pcm;

    while !remaining.is_empty() {
        remaining = push_limited(producer, remaining, limit);
        if remaining.is_empty() {
            break;
        }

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
            Ok(PlayerCommand::ReplaceQueue { .. }) => {}
            Ok(PlayerCommand::Play) => {}
            Err(_) => {}
        }

        thread::sleep(Duration::from_millis(2));
    }

    Ok(PushOutcome::Complete)
}

fn decode_head(reader: &mut Reader, frames_wanted: usize) -> Result<(Vec<f32>, Vec<f32>)> {
    let mut all = Vec::with_capacity(frames_wanted.saturating_mul(2));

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

fn seek_to(reader: &mut Reader, position_ms: u64, shared: &Shared) -> Result<()> {
    reader.seek(position_ms)?;
    shared.flush();
    shared.seek_to(position_ms);
    Ok(())
}

/// Drives `play_file` end to end against a generated WAV and a ring the test
/// drains itself. No audio thread, no PipeWire: `Shared::for_test` keeps
/// `stream_rate` at 48 kHz, so `sync_output_rate` returns without asking the
/// graph to switch.
#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;
    use rtrb::{Consumer, RingBuffer};
    use std::path::PathBuf;

    use crate::scan;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("v1vid-playback-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 16-bit stereo PCM at 48 kHz: a 1 kHz tone so "did samples arrive" is not
    /// a question about silence.
    fn write_tone(path: &Path, seconds: f32) -> usize {
        let rate = 48_000u32;
        let channels = 2u16;
        let bits = 16u16;
        let frames = (rate as f32 * seconds) as u32;
        let block_align = channels * bits / 8;
        let data_len = frames * u32::from(block_align);

        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());

        for frame in 0..frames {
            let t = frame as f32 / rate as f32;
            let value =
                ((t * 1_000.0 * std::f32::consts::TAU).sin() * 0.5 * i16::MAX as f32) as i16;
            for _ in 0..channels {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }

        std::fs::write(path, out).unwrap();
        frames as usize
    }

    fn track_at(dir: &Path, seconds: f32) -> (Arc<Track>, usize) {
        let path = dir.join("tone.wav");
        let frames = write_tone(&path, seconds);
        (
            Arc::new(scan::read_track(&path, Default::default()).expect("read the generated wav")),
            frames,
        )
    }

    struct Decoder {
        commands: crossbeam_channel::Sender<PlayerCommand>,
        shared: Shared,
        consumer: Consumer<f32>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Decoder {
        fn start() -> Self {
            let (producer, consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
            let (commands, rx) = unbounded();
            let shared = Shared::for_test();
            let thread_shared = shared.clone();
            let handle = std::thread::spawn(move || run_decoder(rx, producer, thread_shared));

            Self {
                commands,
                shared,
                consumer,
                handle: Some(handle),
            }
        }

        fn send(&self, command: PlayerCommand) {
            self.commands.send(command).unwrap();
        }

        fn buffered(&self) -> usize {
            self.consumer.slots()
        }

        fn status(&self) -> crate::model::PlaybackStatus {
            self.shared.state.lock().unwrap().status
        }

        /// Polls until the decode thread has reached `done`. The thread owns
        /// the ring, so a test can only observe it, not wait on it directly.
        fn wait_for(&self, what: &str, done: impl Fn(&Self) -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !done(self) {
                assert!(std::time::Instant::now() < deadline, "never saw {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            let _ = self.commands.send(PlayerCommand::Shutdown);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn drain(consumer: &mut Consumer<f32>) -> (usize, f32) {
        let mut samples = 0;
        let mut peak = 0.0f32;
        while let Ok(sample) = consumer.pop() {
            peak = peak.max(sample.abs());
            samples += 1;
        }
        (samples, peak)
    }

    #[test]
    fn a_loaded_track_plays_out_instead_of_being_cut_off() {
        let dir = scratch("decoder-load");
        let (track, frames) = track_at(&dir, 0.1);
        let decoder = Decoder::start();

        decoder.send(PlayerCommand::Load { track });

        // `finish_after_buffer` defers the stop to the audio thread, so the
        // watermark is the signal that the track ended with audio still queued.
        decoder.wait_for("the finishing watermark", |decoder| {
            decoder.shared.finish_at.load(Ordering::Relaxed) > 0
        });
        assert_eq!(decoder.buffered(), frames * 2);
        assert_eq!(decoder.shared.state.lock().unwrap().queue_len, 1);
    }

    #[test]
    fn loop_all_plays_every_track_without_a_command() {
        let dir = scratch("decoder-loop");
        let (first, first_frames) = track_at(&dir, 0.1);
        let second_dir = scratch("decoder-loop-b");
        let (second, second_frames) = track_at(&second_dir, 0.1);
        let decoder = Decoder::start();

        // Set directly: a queued `SetLoop` would race the first track's decode.
        decoder
            .shared
            .loop_mode
            .store(crate::model::LoopMode::All.as_u8(), Ordering::Relaxed);

        decoder.send(PlayerCommand::PlayQueue {
            tracks: vec![first, second],
            index: 0,
        });

        decoder.wait_for("both tracks in the ring", |decoder| {
            decoder.buffered() >= (first_frames + second_frames) * 2
        });
        assert_eq!(
            decoder.shared.queue_tracks.lock().unwrap().len(),
            2,
            "the mirrored queue drives the UI list"
        );
    }

    #[test]
    fn a_track_that_cannot_be_opened_ends_the_queue_but_not_the_decoder() {
        let dir = scratch("decoder-bad");
        let (good, frames) = track_at(&dir, 0.1);
        let decoder = Decoder::start();

        decoder.send(PlayerCommand::Load {
            track: Arc::new(Track {
                path: "/nonexistent/v1vid-decode-test.wav".into(),
                ..Track::default()
            }),
        });
        // The error must end the queue, not the decode thread: the next Load
        // has to be picked up and played.
        decoder.send(PlayerCommand::Load { track: good });

        decoder.wait_for("the second track in the ring", |decoder| {
            decoder.buffered() == frames * 2
        });
    }

    #[test]
    fn next_with_an_empty_queue_stops() {
        let decoder = Decoder::start();
        // The initial state is already `Stopped`, so start from a playing one
        // or the wait below would pass without the command being handled.
        decoder.shared.state.lock().unwrap().status = crate::model::PlaybackStatus::Playing;
        decoder.send(PlayerCommand::Next);

        decoder.wait_for("the stop", |decoder| {
            decoder.status() == crate::model::PlaybackStatus::Stopped
        });
    }

    #[test]
    fn play_with_an_empty_queue_stops() {
        let decoder = Decoder::start();
        decoder.shared.state.lock().unwrap().status = crate::model::PlaybackStatus::Playing;
        decoder.send(PlayerCommand::Play);

        decoder.wait_for("the stop", |decoder| {
            decoder.status() == crate::model::PlaybackStatus::Stopped
        });
    }

    #[test]
    fn previous_with_an_empty_queue_stops() {
        let decoder = Decoder::start();
        decoder.shared.state.lock().unwrap().status = crate::model::PlaybackStatus::Playing;
        decoder.send(PlayerCommand::Previous);

        decoder.wait_for("the stop", |decoder| {
            decoder.status() == crate::model::PlaybackStatus::Stopped
        });
    }

    #[test]
    fn a_next_during_playback_moves_the_queue_forward() {
        let dir = scratch("decoder-skip");
        let (first, _frames) = track_at(&dir, 5.0);
        let second_dir = scratch("decoder-skip-b");
        let (second, _frames) = track_at(&second_dir, 0.1);
        let decoder = Decoder::start();

        decoder.send(PlayerCommand::PlayQueue {
            tracks: vec![first, second],
            index: 0,
        });
        // The first track is long enough that Pause lands while it plays; the
        // paused branch of `play_file` then holds the track until Next arrives.
        decoder.send(PlayerCommand::Pause);
        decoder.wait_for("the pause", |decoder| {
            decoder.shared.paused.load(Ordering::Relaxed)
        });

        decoder.send(PlayerCommand::Next);
        decoder.wait_for("the queue to move", |decoder| {
            decoder.shared.state.lock().unwrap().queue_index == 1
        });
    }

    #[test]
    fn idle_commands_are_applied_in_order() {
        let decoder = Decoder::start();

        decoder.send(PlayerCommand::SetLoop(crate::model::LoopMode::All));
        decoder.send(PlayerCommand::SetVolume(0.25));
        decoder.send(PlayerCommand::Pause);
        decoder.send(PlayerCommand::Resume);
        decoder.send(PlayerCommand::Seek(10));
        decoder.send(PlayerCommand::Stop);
        // A trailing sentinel: the wait returns only once every command before
        // it has been applied, which a status check cannot guarantee (the
        // initial status is already `Stopped`).
        decoder.send(PlayerCommand::SetVolume(0.5));

        decoder.wait_for("the sentinel volume", |decoder| {
            decoder.shared.volume.load(Ordering::Relaxed) == 0.5f32.to_bits()
        });
        assert!(
            decoder.shared.paused.load(Ordering::Relaxed),
            "Stop pauses the decoder"
        );
        assert_eq!(
            decoder.shared.loop_mode.load(Ordering::Relaxed),
            crate::model::LoopMode::All.as_u8()
        );
    }

    #[test]
    fn a_short_wav_is_decoded_into_the_ring() {
        let dir = scratch("tone");
        let (track, frames) = track_at(&dir, 0.1);

        let (mut producer, mut consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let shared = Shared::for_test();
        let (_tx, rx) = unbounded();

        let flow = play_file(&track, &mut producer, &rx, &shared, false, Vec::new());
        assert!(matches!(flow, Ok(Flow::Done { .. })), "flow was not Done");

        let (samples, peak) = drain(&mut consumer);
        assert_eq!(samples, frames * 2, "one stereo frame per source frame");
        assert!(peak > 0.4, "the tone should arrive, peak was {peak}");
    }

    #[test]
    fn a_stop_command_ends_the_loop_without_waiting_for_the_track() {
        let dir = scratch("stop");
        let (track, _frames) = track_at(&dir, 0.1);

        let (mut producer, _consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let shared = Shared::for_test();
        let (tx, rx) = unbounded();
        tx.send(PlayerCommand::Stop).unwrap();

        let flow = play_file(&track, &mut producer, &rx, &shared, false, Vec::new());
        assert!(matches!(flow, Ok(Flow::Stop)), "a queued Stop wins");
    }

    #[test]
    fn a_pause_command_is_consumed_by_the_paused_loop() {
        let dir = scratch("paused");
        let (track, _frames) = track_at(&dir, 0.1);

        let (mut producer, _consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let shared = Shared::for_test();
        shared.paused.store(true, Ordering::Relaxed);
        let (tx, rx) = unbounded();
        tx.send(PlayerCommand::Stop).unwrap();

        let flow = play_file(&track, &mut producer, &rx, &shared, false, Vec::new());
        assert!(matches!(flow, Ok(Flow::Stop)));
    }

    #[test]
    fn a_crossfade_mixes_the_previous_tail_into_the_head() {
        let dir = scratch("crossfade");
        let (track, frames) = track_at(&dir, 0.2);

        let (mut producer, mut consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let shared = Shared::for_test();
        shared.crossfade_ms.store(200, Ordering::Relaxed);
        let (_tx, rx) = unbounded();

        // 100 ms of the outgoing track, as the queue hands it over.
        let outgoing = vec![0.0f32; frames];
        let flow = play_file(&track, &mut producer, &rx, &shared, false, outgoing);

        // The head is crossfaded with the outgoing tail; the rest is held so the
        // next track can fade into it. `frames` is half the track, in samples.
        let tail_held = match flow {
            Ok(Flow::Done { tail }) => tail.len(),
            _ => panic!("the tail should be held for the next crossfade"),
        };
        assert_eq!(tail_held, frames, "second half held");

        let (mixed, _peak) = drain(&mut consumer);
        assert_eq!(mixed, frames, "the mixed head is what gets played");
    }

    #[test]
    fn replaygain_scales_blocks_in_place() {
        let dir = scratch("replaygain");
        let (mut track, frames) = track_at(&dir, 0.1);
        Arc::get_mut(&mut track)
            .expect("unique track")
            .replaygain_track_gain = Some(-6.020_6);

        let (mut producer, mut consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let shared = Shared::for_test();
        shared
            .replaygain_mode
            .store(ReplayGainMode::Track.as_u8(), Ordering::Relaxed);
        let (_tx, rx) = unbounded();

        let flow = play_file(&track, &mut producer, &rx, &shared, false, Vec::new());
        assert!(matches!(flow, Ok(Flow::Done { .. })), "flow was not Done");

        let (samples, peak) = drain(&mut consumer);
        assert_eq!(samples, frames * 2, "the track length is unchanged");
        assert!(
            (0.20..0.30).contains(&peak),
            "half-scale ReplayGain should leave a ~0.25 peak, got {peak}"
        );
    }

    #[test]
    fn a_seek_starts_the_track_from_the_requested_position() {
        let dir = scratch("seek");
        let (track, frames) = track_at(&dir, 0.2);

        let (mut producer, mut consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let shared = Shared::for_test();
        let (tx, rx) = unbounded();
        tx.send(PlayerCommand::Seek(100)).unwrap();

        let flow = play_file(&track, &mut producer, &rx, &shared, false, Vec::new());
        assert!(matches!(flow, Ok(Flow::Done { .. })), "flow was not Done");

        let (samples, _peak) = drain(&mut consumer);
        let expected = (frames / 2) * 2;
        assert!(
            samples.abs_diff(expected) < 600,
            "half of {frames} frames expected, {samples} samples arrived"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wavpack_dsd_tracks_are_native_candidates_only_when_mono_or_stereo() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audio_test/dsd64_tone.wv");
        let stereo = Track {
            path: fixture.to_string_lossy().into_owned(),
            codec: Some("DSD".into()),
            channels: Some(2),
            ..Track::default()
        };
        assert!(native_candidate(&stereo));
        // A stale scan may still label the codec WavPack; the header probe
        // still routes native DSD playback correctly.
        let stale_codec = Track {
            codec: Some("WavPack".into()),
            ..stereo.clone()
        };
        assert!(native_candidate(&stale_codec));
        let multichannel = Track {
            channels: Some(4),
            ..stereo.clone()
        };
        assert!(!native_candidate(&multichannel));
        for extension in ["dsf", "dff"] {
            let stereo_dsd = Track {
                path: PathBuf::from(format!("album.{extension}"))
                    .to_string_lossy()
                    .into_owned(),
                codec: Some("DSD".into()),
                channels: Some(2),
                ..Track::default()
            };
            assert!(native_candidate(&stereo_dsd), "{extension}");
            let multichannel_dsd = Track {
                channels: Some(6),
                ..stereo_dsd
            };
            assert!(!native_candidate(&multichannel_dsd), "{extension}");
        }
        let pcm_wavpack = Track {
            path: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/audio_test/stereo_48k_16b.wv")
                .to_string_lossy()
                .into_owned(),
            codec: Some("WavPack".into()),
            ..Track::default()
        };
        assert!(!native_candidate(&pcm_wavpack));
    }

    #[test]
    fn automatic_stream_switch_drains_the_buffered_tail_first() {
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(crate::player::RING_SAMPLES);
        let (_tx, rx) = unbounded();
        let shared = Shared::for_test();
        let buffered = [0.1f32, 0.2];
        let mut drain = vec![0.3f32, 0.4];
        for sample in buffered {
            producer.push(sample).unwrap();
        }
        let expected: Vec<f32> = buffered.into_iter().chain(drain.iter().copied()).collect();
        let expected_len = expected.len();

        let handle = std::thread::spawn(move || {
            let mut received = Vec::new();
            while received.len() < expected_len {
                if let Ok(sample) = consumer.pop() {
                    received.push(sample);
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            received
        });

        let flow = drain_before_switch(&mut producer, &rx, &shared, &mut drain).unwrap();
        assert!(flow.is_none());
        assert!(drain.is_empty());
        assert_eq!(handle.join().unwrap(), expected);
    }

    #[test]
    fn stream_switch_detection_follows_the_output_rate() {
        let shared = Shared::for_test();
        shared
            .audio_mode
            .store(crate::model::AudioMode::Follow.as_u8(), Ordering::Relaxed);
        shared.stream_rate.store(44_100, Ordering::Relaxed);
        shared.requested_rate.store(44_100, Ordering::Relaxed);
        let at = |rate: u32| Track {
            sample_rate: Some(rate),
            ..Track::default()
        };
        assert!(!track_needs_stream_switch(&at(44_100), &shared));
        assert!(track_needs_stream_switch(&at(96_000), &shared));
        shared.requested_rate.store(48_000, Ordering::Relaxed);
        assert!(track_needs_stream_switch(&at(44_100), &shared));
        shared.requested_rate.store(44_100, Ordering::Relaxed);
        assert!(!track_needs_stream_switch(&at(44_100), &shared));
        let dsd_pcm = Track {
            path: "album.dsf".into(),
            sample_rate: Some(2_822_400),
            codec: Some("DSD".into()),
            ..Track::default()
        };
        // Shared's default DSD mode is Auto, where native DSD is available on
        // Linux; force PCM to test the 176.4 kHz FIR target instead.
        shared
            .dsd_mode
            .store(crate::model::DsdMode::Pcm.as_u8(), Ordering::Relaxed);
        assert!(track_needs_stream_switch(&dsd_pcm, &shared));
        shared.stream_rate.store(176_400, Ordering::Relaxed);
        shared.requested_rate.store(176_400, Ordering::Relaxed);
        assert!(!track_needs_stream_switch(&dsd_pcm, &shared));
    }
}
