//! Non-Linux output stub.
//!
//! The fields match the PipeWire control so `player.rs` can build the same
//! struct. `run_audio` reports the missing backend; the daemon logs it and the
//! decoder still runs, which is enough for a compile check and keeps the
//! failure visible at runtime.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64};

use crate::eq::EqControl;
use crate::equal_loudness::EqualLoudnessControl;
use crate::error::{Error, Result};

#[allow(dead_code)]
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
    pub(crate) equal_loudness: Arc<EqualLoudnessControl>,
    pub(crate) crossfeed: Arc<AtomicU8>,
    pub(crate) audio_mode: Arc<AtomicU8>,
    pub(crate) requested_rate: Arc<AtomicU32>,
    pub(crate) stream_rate: Arc<AtomicU32>,
    pub(crate) output_epoch: Arc<AtomicU64>,
}

pub(crate) fn run_audio(_consumer: rtrb::Consumer<f32>, _control: AudioControl) -> Result<()> {
    Err(Error::Audio(
        "audio output is not implemented on this platform".into(),
    ))
}
