//! Audio output.
//!
//! The PipeWire stream is Linux-only. Other platforms get a stub that keeps
//! the player state machine compiling; a real backend lands with the platform
//! port.

#[cfg(target_os = "linux")]
#[path = "output/linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
pub(super) use imp::{AudioControl, run_audio};

#[cfg(not(target_os = "linux"))]
#[path = "output/stub.rs"]
mod imp;

#[cfg(not(target_os = "linux"))]
pub(super) use imp::{AudioControl, run_audio};
