//! Tray icon, per platform.
//!
//! Linux uses StatusNotifierItem over D-Bus (`ksni`); Windows uses
//! `Shell_NotifyIcon` on a hidden top-level window. Both own the same
//! `DesiredState` and let the supervisor start `v1vid-ui.exe`.

#[cfg(any(windows, test))]
pub(crate) mod status;

#[cfg(target_os = "linux")]
mod icons;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::spawn;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::spawn;
