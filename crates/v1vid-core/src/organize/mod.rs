//! User-initiated, classification-based file relocation with dry-run plans,
//! conflict checks, persistent journals and rollback.
//!
//! This module is independent from the vocal classification job. It only moves
//! files when the user confirms a previously previewed plan token while
//! playback is stopped, and it updates SQLite/player paths in step with the
//! filesystem operations.

mod apply;
mod categories;
mod fs_ops;
mod index;
mod job;
mod journal;
mod plan;
mod plan_album;
mod plan_album_split;
mod plan_file;
mod probe_cache;
mod reference;
mod rollback;
mod sync;
#[cfg(test)]
mod tests;

use apply::*;
use categories::*;
use fs_ops::*;
use index::*;
use job::*;
use journal::*;
use plan::*;
use plan_album::*;
use plan_album_split::*;
use plan_file::*;
use probe_cache::*;
use reference::*;
use rollback::*;
use sync::*;

pub use job::OrganizeJob;
#[cfg(test)]
pub(crate) use plan::build_plan;
pub(crate) use plan::{build_plan_mode, compact_plan};
pub(crate) use plan_album::build_album_plan_for_path;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::album;
use crate::api::dto::{
    OrganizeAction, OrganizeJournalSummary, OrganizeMode, OrganizePlan, OrganizePlanEntry,
    OrganizePlanFile, OrganizeStatus, OrganizeSummary, VocalClass, VocalEntry, VocalSource,
};
use crate::cue;
use crate::db::{
    AlbumKeyDelete, AlbumKeyMove, Db, OrganizeProbeRow, ReferenceRelocate, StoredAlbumVocal,
    TrackPathMove,
};
use crate::error::{Error, Result};
use crate::model::{PlaybackStatus, Track};
use crate::parallel::{parallel_map, parallel_map_with};
use crate::paths;
use crate::player::Player;

pub const CATEGORY_VOCAL: &str = "人声";
pub const CATEGORY_INSTRUMENTAL: &str = "纯音乐";
pub const CATEGORY_UNKNOWN: &str = "未判定";

const JOURNAL_KEEP: usize = 50;
const APPLY_BATCH_MAX_UNITS: usize = 2048;
const JOURNAL_FORMAT: &str = "v1vid-organize-journal";
const JOURNAL_VERSION: u32 = 5;
const LEGACY_INTEGRITY_JOURNAL_VERSION: u32 = 2;

fn legacy_journal_version() -> u32 {
    1
}

/// One physical file move inside a journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalFile {
    source: String,
    target: String,
    /// `audio`, `cue`, `lrc`, `cover`, or `album`.
    kind: String,
    /// Copy instead of move (shared cover image); rollback removes the copy.
    #[serde(default)]
    copy: bool,
    /// `planned` or `moved`; recovery also verifies the filesystem, so a
    /// crash between the move and a journal checkpoint is still recoverable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_mtime: Option<i64>,
    /// Content fingerprint for copied files (shared covers), used so rollback
    /// never deletes a replacement the user put at the copy target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_hash: Option<String>,
}

/// One embedded Album-tag rewrite bound to an organizer split/rename.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JournalTagWrite {
    /// Path where the tag is written (after the file/directory move).
    path: String,
    /// Path before the move; rollback falls back to this if files were already
    /// moved back by an interrupted rollback.
    source_path: String,
    format: String,
    #[serde(default)]
    old_album: Option<String>,
    new_album: String,
    before_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_hash: Option<String>,
    /// `planned`, `written` or `restored`.
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(crate) type PlannedTagWrite = JournalTagWrite;

/// Persistent record of one apply operation, enough to restore files and DB
/// paths in reverse.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrganizeJournal {
    /// Envelope format marker; empty only for legacy pre-v2 journals.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Journal schema version (2 adds integrity fields and recovery state).
    #[serde(default = "legacy_journal_version")]
    pub version: u32,
    /// FNV-1a of the journal with `checksum` cleared; legacy journals have none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checksum: String,
    pub id: String,
    /// Shared by every batch of one multi-batch apply/rollback operation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_total: Option<usize>,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied`, `rolling_back` or `rolled_back`.
    pub state: String,
    /// Coarse progress checkpoint inside `applying`/`rolling_back`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    pub files: Vec<JournalFile>,
    pub tracks: Vec<TrackPathMove>,
    /// Album-level row key/state moves; empty for legacy file-mode journals.
    #[serde(default)]
    pub albums: Vec<AlbumKeyMove>,
    /// Legacy `album_vocal` rows retired by a mixed-album split.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub album_deletes: Vec<AlbumKeyDelete>,
    /// Embedded `(Instrumental)` Album-tag writes with CAS hashes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<JournalTagWrite>,
    pub bytes: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Source album directories to prune when empty after a split apply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleanup_dirs: Vec<String>,
    /// Target album directories to prune when empty after a rollback.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rollback_cleanup_dirs: Vec<String>,
    /// Album-reference manifest checkpoints (exact before/after bytes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manifests: Vec<OrganizeManifestCheckpoint>,
    /// `track_refs` path cascades paired with moved keepers/directories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_relocates: Vec<ReferenceRelocate>,
}

impl OrganizeJournal {
    fn summary(&self) -> OrganizeJournalSummary {
        OrganizeJournalSummary {
            id: self.id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            state: self.state.clone(),
            files: self.files.len(),
            tracks: self.tracks.len(),
            bytes: self.bytes,
            error: self.error.clone(),
        }
    }

    fn audio_moves(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter(|file| file.kind == "audio")
            .map(|file| (file.source.clone(), file.target.clone()))
            .collect()
    }
}

/// One file move prepared for a plan entry.
#[derive(Debug, Clone)]
pub(crate) struct PlannedFile {
    source: PathBuf,
    target: PathBuf,
    kind: &'static str,
    copy: bool,
}

/// All internal details for one movable media file.
#[derive(Debug, Clone)]
pub(crate) struct PlannedMove {
    root: PathBuf,
    files: Vec<PlannedFile>,
    tracks: Vec<TrackPathMove>,
    tags: Vec<PlannedTagWrite>,
}

/// One complete album directory prepared for a move.
#[derive(Debug, Clone)]
pub(crate) struct PlannedAlbumMove {
    root: PathBuf,
    source_dir: PathBuf,
    target_dir: PathBuf,
    bytes: u64,
    file_count: usize,
    tracks: Vec<TrackPathMove>,
    tags: Vec<PlannedTagWrite>,
    album: AlbumKeyMove,
}

/// A plan plus the executable details hidden from the wire DTO.
#[derive(Debug, Clone)]
pub(crate) struct BuiltPlan {
    #[cfg_attr(not(test), allow(dead_code))]
    pub mode: OrganizeMode,
    pub public: OrganizePlan,
    pub moves: Vec<PlannedMove>,
    pub album_moves: Vec<PlannedAlbumMove>,
    pub album_deletes: Vec<AlbumKeyDelete>,
    pub cleanup_dirs: Vec<String>,
    pub rollback_cleanup_dirs: Vec<String>,
    pub reference_manifests: Vec<OrganizeManifestCheckpoint>,
    pub reference_relocates: Vec<ReferenceRelocate>,
}
