//! Typed IPC boundary used by the UI, lyrics overlay and `ctl`.
//!
//! The daemon side still routes method names through `Engine::dispatch`; this
//! module keeps those strings in one place and gives callers typed results.

pub mod client;
pub mod dto;

pub use crate::sink::{OutputPreference, SinkInfo};
pub use client::*;
pub use dto::{
    AlbumVocalEntry, AlbumVocalSnapshot, CreatedPlaylist, LibraryRow, LibrarySnapshot, LibrarySync,
    LibraryTrack, OrganizeAction, OrganizeJournalSummary, OrganizeMode, OrganizePlan,
    OrganizePlanEntry, OrganizePlanFile, OrganizeStatus, OrganizeSummary, OutputPreferenceStatus,
    PlaylistEntry, PlaylistRow, PlaylistSnapshot, PlaylistSummary, VocalClass, VocalEntry,
    VocalSnapshot, VocalSource,
};
