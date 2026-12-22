//! The daemon control channel.
//!
//! Unix binds a socket under `$XDG_RUNTIME_DIR`; Windows creates a named pipe
//! scoped to the logged-in user. Both speak the protocol in `protocol`, so
//! callers (`ctl`, the UI, the lyrics process) never branch on the platform.

pub(crate) mod protocol;

#[cfg(any(unix, windows))]
mod pool;

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;

#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

#[cfg(not(any(unix, windows)))]
#[path = "stub.rs"]
mod imp;

pub(crate) use imp::request_raw_with_timeout;
pub use imp::{request, request_with_timeout, serve};
pub use protocol::Reply;

/// True when a daemon already answers on this session's control socket.
///
/// Unix binds a socket under `$XDG_RUNTIME_DIR`, and `serve` unlinks whatever
/// is there before binding, so without this check a second daemon silently
/// replaces the first one's socket and opens the audio device a second time
/// (which is how native DSD ended up with an ALSA `EIO`). Windows cannot reach
/// that state: the daemon holds a named mutex instead.
#[cfg(unix)]
pub use imp::daemon_running;
