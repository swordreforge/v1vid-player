//! Platform-specific backends.
//!
//! `format` is pure so its tests run on any host; the Windows module is only
//! compiled there.

pub mod format;

#[cfg(windows)]
pub mod windows;
