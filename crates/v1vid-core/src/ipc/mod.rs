//! The daemon control channel.
//!
//! Unix binds a socket under `$XDG_RUNTIME_DIR`; Windows creates a named pipe
//! scoped to the logged-in user. Both speak the protocol in [`protocol`], so
//! callers (`ctl`, the UI, the lyrics process) never branch on the platform.

pub(crate) mod protocol;

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;

#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

#[cfg(not(any(unix, windows)))]
#[path = "stub.rs"]
mod imp;

pub use imp::{request, request_with_timeout, serve};
