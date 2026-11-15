//! Typed IPC boundary used by the UI, lyrics overlay and `ctl`.
//!
//! The daemon side still routes method names through `Engine::dispatch`; this
//! module keeps those strings in one place and gives callers typed results.

pub mod client;
pub mod dto;

pub use crate::output::SinkInfo;
pub use client::*;
pub use dto::{CreatedPlaylist, PlaylistEntry, PlaylistSummary};
