//! Audio output.
//!
//! The PipeWire stream is Linux-only. Other platforms get a stub that keeps
//! the player state machine compiling; a real backend lands with the platform
//! port.

mod process;

pub(super) use process::AudioControl;

#[cfg(target_os = "linux")]
#[path = "output/linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
pub(super) use imp::run_audio;

#[cfg(windows)]
#[path = "output/windows.rs"]
mod imp;

#[cfg(windows)]
pub(super) use imp::run_audio;

#[cfg(not(any(target_os = "linux", windows)))]
#[path = "output/stub.rs"]
mod imp;

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) use imp::run_audio;
