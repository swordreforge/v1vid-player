//! Output hotplug monitoring.
//!
//! The PipeWire registry monitor is Linux-only. Other platforms keep the same
//! `OutputWatch` shape so the player state machine compiles, but nothing
//! claims or watches sinks yet.

#[cfg(target_os = "linux")]
#[path = "hotplug/linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
pub(super) use imp::{OutputWatch, spawn};

#[cfg(not(target_os = "linux"))]
#[path = "hotplug/stub.rs"]
mod imp;

#[cfg(not(target_os = "linux"))]
pub(super) use imp::{OutputWatch, spawn};
