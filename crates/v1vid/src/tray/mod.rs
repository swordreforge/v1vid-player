//! Tray icon, per platform.
//!
//! Linux uses StatusNotifierItem over D-Bus (`ksni`); Windows uses
//! `Shell_NotifyIcon` on a message-only window. Both own the same
//! `DesiredState` and let the supervisor start `v1vid-ui.exe`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::spawn;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::spawn;
