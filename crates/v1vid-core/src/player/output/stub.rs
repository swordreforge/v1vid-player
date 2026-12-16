//! Non-Linux output stub.
//!
//! The fields match the PipeWire control so `player.rs` can build the same
//! struct. `run_audio` reports the missing backend; the daemon logs it and the
//! decoder still runs, which is enough for a compile check and keeps the
//! failure visible at runtime.

use crate::error::{Error, Result};

use crate::player::output::process::AudioControl;

pub(crate) fn run_audio(_consumer: rtrb::Consumer<f32>, _control: AudioControl) -> Result<()> {
    Err(Error::Audio(
        "audio output is not implemented on this platform".into(),
    ))
}
