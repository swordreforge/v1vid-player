//! Output hotplug monitoring.
//!
//! The claim policy is shared; the mechanism is per platform. PipeWire
//! registry/metadata events drive Linux, `IMMNotificationClient` drives
//! Windows, and other platforms keep the same `OutputWatch` shape with no
//! monitor.

mod watch;

pub(crate) use watch::OutputWatch;

#[cfg(target_os = "linux")]
#[path = "hotplug/linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
pub(super) use imp::spawn;

#[cfg(windows)]
#[path = "hotplug/windows.rs"]
mod imp;

#[cfg(windows)]
pub(super) use imp::spawn;

#[cfg(not(any(target_os = "linux", windows)))]
#[path = "hotplug/stub.rs"]
mod imp;

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) use imp::spawn;
