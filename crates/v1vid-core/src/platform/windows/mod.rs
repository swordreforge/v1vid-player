//! Windows platform backends.

pub mod audio;
#[cfg(windows)]
pub mod identity;
pub mod notify;
pub mod policy;
pub mod volume;
