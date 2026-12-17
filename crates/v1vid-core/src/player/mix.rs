//! Ring-buffer mixing and blocking push helpers.
//!
//! These helpers are independent of the decoder and PipeWire: they only move
//! f32 frames through the ring or blend two buffers.

use std::thread;
use std::time::Duration;

use crossbeam_channel::Receiver;
use rtrb::Producer;

use crate::player::{CHANNELS, PlayerCommand, RING_SAMPLES, RING_SECONDS};

pub(super) fn crossfade_mix(outgoing: &[f32], incoming: &[f32]) -> Vec<f32> {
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

pub(super) fn pending_frames(producer: &Producer<f32>) -> u64 {
    (used_samples(producer) / CHANNELS) as u64
}

pub(super) fn used_samples(producer: &Producer<f32>) -> usize {
    RING_SAMPLES.saturating_sub(producer.slots())
}

/// Soft fill limit: [`RING_SECONDS`] of audio at the stream's actual rate.
///
/// The allocation is sized for `MAX_RATE` so a 384 kHz stream still gets its
/// three seconds, but the same sample count at 44.1 kHz would buffer about 26
/// seconds. Keeping the decoder near the real playback position bounds how
/// much audio a late error can strand and keeps track transitions close to
/// the audible boundary.
pub(super) fn ring_limit(rate: u32) -> usize {
    (rate as usize)
        .saturating_mul(CHANNELS)
        .saturating_mul(RING_SECONDS)
        .min(RING_SAMPLES)
}

/// Copies as much of `pcm` as the soft `limit` and the ring allow, returning
/// the unwritten remainder.
///
/// The ring side is a slice copy (`push_partial_slice`) instead of one
/// `used_samples`/`push` pair per sample, so a decoder block crosses the ring
/// in a handful of operations rather than thousands.
pub(super) fn push_limited<'a>(
    producer: &mut Producer<f32>,
    pcm: &'a [f32],
    limit: usize,
) -> &'a [f32] {
    let used = used_samples(producer);
    let room = limit.saturating_sub(used).min(pcm.len());
    if room == 0 {
        return pcm;
    }
    let (pushed, _) = producer.push_partial_slice(&pcm[..room]);
    &pcm[pushed.len()..]
}

/// Pushes `pcm` into the ring, waiting for the audio thread to make room.
///
/// Returns `false` when a control command is waiting, and leaves it queued for
/// the decoder loop. Without that check a command could sit behind a full ring
/// forever: the tail of a finished track is pushed here, and if the audio
/// thread is not draining (paused stream, dead device) nothing else would ever
/// look at the channel again. The tail loses whatever was not yet pushed, which
/// is the right trade for a stop or a quit.
pub(super) fn push_blocking(
    producer: &mut Producer<f32>,
    pcm: &[f32],
    limit: usize,
    rx: &Receiver<PlayerCommand>,
) -> bool {
    let mut remaining = pcm;
    while !remaining.is_empty() {
        remaining = push_limited(producer, remaining, limit);
        if remaining.is_empty() {
            break;
        }

        if !rx.is_empty() {
            return false;
        }

        thread::sleep(Duration::from_millis(2));
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;
    use rtrb::RingBuffer;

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
    fn a_push_with_room_goes_straight_through() {
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(RING_SAMPLES);
        let (_tx, rx) = unbounded();

        assert!(push_blocking(&mut producer, &[0.25, 0.5], 64, &rx));
        assert_eq!(consumer.pop(), Ok(0.25));
        assert_eq!(consumer.pop(), Ok(0.5));
    }

    #[test]
    fn push_limited_stops_at_the_limit_and_returns_the_remainder() {
        let (mut producer, mut consumer) = RingBuffer::<f32>::new(RING_SAMPLES);
        let pcm = [1.0, 2.0, 3.0, 4.0];

        let remainder = push_limited(&mut producer, &pcm, 3);

        assert_eq!(remainder, &[4.0]);
        assert_eq!(consumer.pop(), Ok(1.0));
        assert_eq!(consumer.pop(), Ok(2.0));
        assert_eq!(consumer.pop(), Ok(3.0));
    }

    #[test]
    fn a_waiting_command_aborts_the_blocking_push_and_stays_queued() {
        let (mut producer, _consumer) = RingBuffer::<f32>::new(RING_SAMPLES);
        let (tx, rx) = unbounded();

        // Fill the soft limit so the next sample has to wait for the audio
        // thread, which never drains here.
        for _ in 0..64 {
            producer.push(0.0).unwrap();
        }

        tx.send(PlayerCommand::Stop).unwrap();

        assert!(
            !push_blocking(&mut producer, &[1.0], 64, &rx),
            "the loop has to get its turn"
        );
        assert!(!rx.is_empty(), "the command is still there to be handled");
    }

    #[test]
    fn ring_limit_is_three_seconds_at_the_stream_rate() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            assert_eq!(
                ring_limit(rate),
                rate as usize * CHANNELS * RING_SECONDS,
                "limit at {rate} Hz"
            );
        }

        // 384 kHz fills the allocation exactly; anything above it is capped.
        assert_eq!(ring_limit(384_000), RING_SAMPLES);
        assert_eq!(ring_limit(768_000), RING_SAMPLES);
    }
}
