//! Ring-buffer mixing and blocking push helpers.
//!
//! These helpers are independent of the decoder and PipeWire: they only move
//! f32 frames through the ring or blend two buffers.

use std::thread;
use std::time::Duration;

use rtrb::{Producer, PushError};

use super::{CHANNELS, RING_SAMPLES};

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
    let used = RING_SAMPLES.saturating_sub(producer.slots());
    (used / CHANNELS) as u64
}

pub(super) fn push_blocking(producer: &mut Producer<f32>, pcm: &[f32]) {
    for &sample in pcm {
        let mut sample = sample;

        while let Err(PushError::Full(returned)) = producer.push(sample) {
            sample = returned;
            thread::sleep(Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
