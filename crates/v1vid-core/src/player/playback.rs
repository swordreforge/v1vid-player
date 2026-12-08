//! Decoder loop, gapless playback, crossfade mixing and seek handling.

use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crossbeam_channel::Receiver;
use rtrb::{Producer, PushError};

use crate::error::Result;
#[cfg(windows)]
use crate::model::DsdMode;
use crate::model::Track;
use crate::replaygain;

use super::PlayerCommand;
use super::mix::{crossfade_mix, pending_frames, push_blocking, ring_limit, used_samples};
#[cfg(target_os = "linux")]
use super::native_dsd::play_native_dsd;
use super::queue::QueueState;
use super::state::Shared;
use crate::decode::Reader;
#[cfg(windows)]
use crate::hardware_volume::HardwareVolume;

pub(super) enum Flow {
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

pub(super) fn run_decoder(
    rx: Receiver<PlayerCommand>,
    mut producer: Producer<f32>,
    shared: Shared,
) {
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
                            push_blocking(&mut producer, &tail, ring_limit(shared.rate()));
                            pending = Some(Pending {
                                track: next_track,
                                tail: Vec::new(),
                                auto: true,
                            });
                        }
                    } else {
                        push_blocking(&mut producer, &tail, ring_limit(shared.rate()));
                        finish_after_buffer(&producer, &shared);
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

                    // A decode error ends this track, but the PCM decoded so
                    // far is still in the ring and has not been heard. Treat
                    // it like EOF so the buffer plays out instead of
                    // `begin()` flushing it and cutting the track short.
                    if let Some(next_track) = queue.advance_on_eof(shared.loop_mode()) {
                        pending = Some(Pending {
                            track: next_track,
                            tail: Vec::new(),
                            auto: true,
                        });
                    } else {
                        finish_after_buffer(&producer, &shared);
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

/// Whether a track may use the native DSD passthrough.
///
/// Only whole files qualify: passthrough streams the file from its first
/// block, so a CUE span of a DSD file has to stay on the PCM path where its
/// start and end are honoured.
#[cfg(target_os = "linux")]
fn native_candidate(track: &Track) -> bool {
    track.cue_span().is_none()
        && Path::new(track.media())
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| {
                value.eq_ignore_ascii_case("dsf") || value.eq_ignore_ascii_case("dff")
            })
}

/// Whether this track should use DoP at all: whole DSD files while the user
/// selected `DsdMode::Dop`.
#[cfg(windows)]
fn dop_candidate(track: &Track, shared: &Shared) -> bool {
    if shared.dsd_mode() != DsdMode::Dop || track.cue_span().is_some() {
        return false;
    }

    Path::new(track.media())
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf") || value.eq_ignore_ascii_case("dff"))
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

fn play_file(
    track: &Track,
    producer: &mut Producer<f32>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
    auto: bool,
    incoming_tail: Vec<f32>,
) -> Result<Flow> {
    #[cfg(target_os = "linux")]
    if native_candidate(track)
        && let Some(flow) = play_native_dsd(track, rx, shared)?
    {
        return Ok(flow);
    }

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

    // Pick the output rate before anything is decoded: `fixed48` keeps the old
    // pipeline, `follow`/`bitperfect` take the track's own rate. DoP already
    // negotiated its PCM rate through `try_dop` and must not be resampled.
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

    // A rate change cannot be crossfaded (the ring holds frames of the old
    // rate and is flushed above); the transition becomes a cut. DoP words
    // cannot be mixed with anything either.
    let mut incoming_tail = incoming_tail;
    if reader.is_dop() || rate != previous_rate {
        incoming_tail.clear();
    }

    // Crossfade mixes two signals, which is not bit-perfect by definition.
    let fade_frames = if shared.bypassing() {
        0
    } else {
        shared.crossfade_frames()
    };
    let duration_frames = ((track.duration_ms as usize).saturating_mul(rate as usize)) / 1000;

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
        let rg_gain = if shared.bypassing() {
            1.0
        } else {
            replaygain::gain_for_track(
                track,
                shared.replaygain_mode(),
                shared.replaygain_target_lufs(),
            )
        };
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

    let rg_gain = if shared.bypassing() {
        1.0
    } else {
        replaygain::gain_for_track(
            ctx.track,
            shared.replaygain_mode(),
            shared.replaygain_target_lufs(),
        )
    };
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
    let limit = ring_limit(shared.rate());

    for &sample in pcm {
        let mut sample = sample;
        loop {
            if used_samples(producer) < limit {
                match producer.push(sample) {
                    Ok(()) => break,
                    Err(PushError::Full(returned)) => sample = returned,
                }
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
                Ok(PlayerCommand::Play) => {}
                Err(_) => {}
            }

            thread::sleep(Duration::from_millis(2));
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

fn seek_to(reader: &mut Reader, position_ms: u64, shared: &Shared) -> Result<()> {
    reader.seek(position_ms)?;
    shared.flush();
    shared.seek_to(position_ms);
    Ok(())
}
