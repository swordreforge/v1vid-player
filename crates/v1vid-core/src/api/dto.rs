use std::collections::{HashMap, HashSet};

use rkyv::{Archive, Deserialize as RkyvDeserialize, Serialize as RkyvSerialize};
use serde::{Deserialize, Serialize};

use crate::audio_test::EvidenceReport;
use crate::error::{Error, Result};
use crate::lyrics::LyricDoc;
use crate::model::Track;
use crate::sink::OutputPreference;

/// Compact description of one row in the library list.
///
/// The UI and lite shell only need the metadata used for grouping, searching,
/// quality labels and artwork; the rest of `Track` stays available through
/// `library.list` for `ctl` and older clients. Repeated strings are stored
/// once in [`LibrarySnapshot::strings`] and referenced by index here.
#[derive(Debug, Clone, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct LibraryTrack {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_no: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc_no: Option<u32>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_path: Option<u32>,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_path: Option<u32>,
    /// `active` / `invalid` when this row is an album reference virtual track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_state: Option<String>,
    /// String-table index of the resolved keeper path (active refs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_keeper: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_invalid_code: Option<String>,
}

/// Borrowed view of one snapshot row with string-table indices resolved.
/// UI and lite keep the `Arc<LibrarySnapshot>` instead of rebuilding `Track`s.
#[derive(Debug, Clone, Copy)]
pub struct LibraryRow<'a> {
    snapshot: &'a LibrarySnapshot,
    row: &'a LibraryTrack,
}

impl<'a> LibraryRow<'a> {
    fn text(&self, index: Option<u32>) -> &'a str {
        index
            .and_then(|index| self.snapshot.strings.get(index as usize))
            .map(String::as_str)
            .unwrap_or("")
    }

    fn optional_text(&self, index: Option<u32>) -> Option<&'a str> {
        index
            .and_then(|index| self.snapshot.strings.get(index as usize))
            .map(String::as_str)
    }

    pub fn path(&self) -> &'a str {
        &self.row.path
    }

    pub fn title(&self) -> &'a str {
        &self.row.title
    }

    pub fn artist(&self) -> &'a str {
        self.text(self.row.artist)
    }

    pub fn album(&self) -> &'a str {
        self.text(self.row.album)
    }

    pub fn album_artist(&self) -> Option<&'a str> {
        self.optional_text(self.row.album_artist)
    }

    pub fn artist_or_album_artist(&self) -> &'a str {
        self.album_artist()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| self.artist())
    }

    pub fn track_no(&self) -> Option<u32> {
        self.row.track_no
    }

    pub fn disc_no(&self) -> Option<u32> {
        self.row.disc_no
    }

    pub fn duration_ms(&self) -> u64 {
        self.row.duration_ms
    }

    pub fn bitrate(&self) -> Option<u32> {
        self.row.bitrate
    }

    pub fn sample_rate(&self) -> Option<u32> {
        self.row.sample_rate
    }

    pub fn channels(&self) -> Option<u32> {
        self.row.channels
    }

    pub fn codec(&self) -> Option<&'a str> {
        self.optional_text(self.row.codec)
    }

    pub fn cover_path(&self) -> Option<&'a str> {
        self.optional_text(self.row.cover_path)
    }

    pub fn media_path(&self) -> Option<&'a str> {
        self.optional_text(self.row.media_path)
    }

    pub fn reference_state(&self) -> Option<&str> {
        self.row.reference_state.as_deref()
    }

    pub fn reference_keeper(&self) -> Option<&'a str> {
        self.optional_text(self.row.reference_keeper)
    }

    pub fn reference_invalid_code(&self) -> Option<&str> {
        self.row.reference_invalid_code.as_deref()
    }

    pub fn is_reference(&self) -> bool {
        self.reference_state().is_some()
    }

    pub fn is_reference_active(&self) -> bool {
        self.reference_state() == Some("active") && self.reference_keeper().is_some()
    }

    pub fn media(&self) -> &'a str {
        if self.is_reference_active()
            && let Some(keeper) = self.reference_keeper()
        {
            return keeper;
        }
        self.media_path().unwrap_or_else(|| self.path())
    }

    pub fn size(&self) -> u64 {
        self.row.size
    }
}

impl crate::variant::TrackInfo for LibraryRow<'_> {
    fn path(&self) -> &str {
        self.row.path.as_str()
    }

    fn codec(&self) -> Option<&str> {
        self.optional_text(self.row.codec)
    }

    fn bitrate(&self) -> Option<u32> {
        self.row.bitrate
    }

    fn sample_rate(&self) -> Option<u32> {
        self.row.sample_rate
    }

    fn channels(&self) -> Option<u32> {
        self.row.channels
    }

    fn size(&self) -> u64 {
        self.row.size
    }

    fn duration_ms(&self) -> u64 {
        self.row.duration_ms
    }
}

/// Full library list with repeated text interned into a string table.
#[derive(
    Debug, Clone, Default, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize,
)]
pub struct LibrarySnapshot {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<LibraryTrack>,
}

impl LibrarySnapshot {
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Borrows one row; the returned view resolves its strings from the
    /// snapshot table without cloning.
    pub fn row(&self, index: usize) -> Option<LibraryRow<'_>> {
        self.tracks.get(index).map(|row| LibraryRow {
            snapshot: self,
            row,
        })
    }

    /// Iterates all rows in library order.
    pub fn rows(&self) -> impl Iterator<Item = LibraryRow<'_>> {
        self.tracks.iter().map(move |row| LibraryRow {
            snapshot: self,
            row,
        })
    }

    /// Serialize to the binary rkyv format used by `library.snapshot` with
    /// `format = "rkyv"`. The format features are pinned in Cargo.toml and the
    /// frame schema in `ipc::protocol`; changing either is a wire break.
    pub fn to_rkyv(&self) -> Result<Vec<u8>> {
        let mut buffer = Vec::new();
        self.to_rkyv_into(&mut buffer)?;
        Ok(buffer)
    }

    /// Serialize into a caller-supplied buffer, clearing it first and keeping
    /// its capacity for the next snapshot. Avoids the `AlignedVec` temporary
    /// that `rkyv::to_bytes` would otherwise allocate and copy.
    pub fn to_rkyv_into(&self, buffer: &mut Vec<u8>) -> Result<()> {
        buffer.clear();
        rkyv::api::high::to_bytes_in::<_, rkyv::rancor::Error>(self, &mut *buffer)
            .map_err(|error| Error::Other(format!("rkyv encode snapshot: {error}")))?;
        Ok(())
    }

    /// Validate a received rkyv snapshot with `bytecheck` and rebuild the
    /// owned snapshot used by the current UI conversion path.
    pub fn from_rkyv(bytes: &[u8]) -> Result<Self> {
        rkyv::from_bytes::<Self, rkyv::rancor::Error>(bytes)
            .map_err(|error| Error::Other(format!("rkyv decode snapshot: {error}")))
    }

    /// Builds the compact snapshot from the full rows read from SQLite.
    pub fn from_tracks(tracks: Vec<Track>) -> Self {
        let mut strings = SnapshotInterner::new();
        let mut rows = Vec::with_capacity(tracks.len());

        for track in tracks {
            let reference_state = track
                .reference
                .as_ref()
                .map(|reference| reference.state.as_str().to_owned());
            let reference_keeper = track
                .reference
                .as_ref()
                .and_then(|reference| reference.keeper_path.as_deref())
                .and_then(|value| strings.intern(value));
            let reference_invalid_code = track
                .reference
                .as_ref()
                .and_then(|reference| reference.invalid_code.clone());
            let artist = strings.intern(&track.artist);
            let album = strings.intern(&track.album);
            let album_artist = track
                .album_artist
                .as_deref()
                .and_then(|value| strings.intern(value));
            let codec = track
                .codec
                .as_deref()
                .and_then(|value| strings.intern(value));
            let cover_path = track
                .cover_path
                .as_deref()
                .and_then(|value| strings.intern(value));
            let media_path = track
                .media_path
                .as_deref()
                .and_then(|value| strings.intern(value));

            rows.push(LibraryTrack {
                path: track.path,
                title: track.title,
                artist,
                album,
                album_artist,
                track_no: track.track_no,
                disc_no: track.disc_no,
                duration_ms: track.duration_ms,
                bitrate: track.bitrate,
                sample_rate: track.sample_rate,
                channels: track.channels,
                codec,
                cover_path,
                size: track.size,
                media_path,
                reference_state,
                reference_keeper,
                reference_invalid_code,
            });
        }

        Self {
            strings: strings.into_strings(),
            tracks: rows,
        }
    }

    /// Merges an incremental `library.sync` delta into this snapshot in place.
    ///
    /// Rows whose path is in `removed` disappear unless the same delta also
    /// supplies that path (the update wins), changed paths replace their row
    /// in place and new paths are appended. Strings from the update table are
    /// remapped onto this snapshot's interned table so no table is duplicated.
    pub fn merge_delta(&mut self, mut update: LibrarySnapshot, removed: &[String]) {
        if update.tracks.is_empty() && removed.is_empty() {
            return;
        }

        if !update.tracks.is_empty() {
            let mut new_strings = Vec::new();
            let remap = if update.strings.is_empty() {
                Vec::new()
            } else {
                let existing: HashMap<&str, u32> = self
                    .strings
                    .iter()
                    .enumerate()
                    .map(|(index, value)| (value.as_str(), index as u32))
                    .collect();
                let base = self.strings.len() as u32;
                let mut new_map: HashMap<&str, u32> = HashMap::new();
                let mut remap = Vec::with_capacity(update.strings.len());
                for value in &update.strings {
                    if let Some(&index) = existing.get(value.as_str()) {
                        remap.push(index);
                    } else if let Some(&index) = new_map.get(value.as_str()) {
                        remap.push(index);
                    } else {
                        let index = base + new_strings.len() as u32;
                        new_strings.push(value.clone());
                        new_map.insert(value.as_str(), index);
                        remap.push(index);
                    }
                }
                drop(existing);
                remap
            };
            self.strings.extend(new_strings);

            for row in &mut update.tracks {
                row.artist = remap_index(row.artist, &remap);
                row.album = remap_index(row.album, &remap);
                row.album_artist = remap_index(row.album_artist, &remap);
                row.codec = remap_index(row.codec, &remap);
                row.cover_path = remap_index(row.cover_path, &remap);
                row.media_path = remap_index(row.media_path, &remap);
                row.reference_keeper = remap_index(row.reference_keeper, &remap);
            }
        }

        if !removed.is_empty() {
            let updated: HashSet<&str> =
                update.tracks.iter().map(|row| row.path.as_str()).collect();
            let removed: HashSet<&str> = removed.iter().map(String::as_str).collect();
            self.tracks.retain(|row| {
                !removed.contains(row.path.as_str()) || updated.contains(row.path.as_str())
            });
        }

        if update.tracks.is_empty() {
            return;
        }

        let replacements: Vec<Option<usize>> = {
            let existing: HashMap<&str, usize> = self
                .tracks
                .iter()
                .enumerate()
                .map(|(index, row)| (row.path.as_str(), index))
                .collect();
            update
                .tracks
                .iter()
                .map(|row| existing.get(row.path.as_str()).copied())
                .collect()
        };
        let mut appended: HashMap<String, usize> = HashMap::new();
        for (row, replacement) in update.tracks.into_iter().zip(replacements) {
            match replacement {
                Some(index) => self.tracks[index] = row,
                None => {
                    if let Some(&index) = appended.get(row.path.as_str()) {
                        self.tracks[index] = row;
                    } else {
                        let index = self.tracks.len();
                        appended.insert(row.path.clone(), index);
                        self.tracks.push(row);
                    }
                }
            }
        }
    }
}

fn remap_index(index: Option<u32>, remap: &[u32]) -> Option<u32> {
    index.and_then(|index| remap.get(index as usize).copied())
}

/// String table shared by the snapshot builders so the DB path and the
/// in-memory `from_tracks` path intern values in exactly the same way.
pub(crate) struct SnapshotInterner {
    strings: Vec<String>,
    keys: HashMap<String, u32>,
}

impl SnapshotInterner {
    pub(crate) fn new() -> Self {
        Self {
            strings: Vec::new(),
            keys: HashMap::new(),
        }
    }

    pub(crate) fn intern(&mut self, value: &str) -> Option<u32> {
        if value.is_empty() {
            return None;
        }
        if let Some(&index) = self.keys.get(value) {
            return Some(index);
        }
        let index = self.strings.len() as u32;
        self.strings.push(value.to_string());
        self.keys.insert(value.to_string(), index);
        Some(index)
    }

    pub(crate) fn into_strings(self) -> Vec<String> {
        self.strings
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaylistSummary {
    pub id: i64,
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatedPlaylist {
    pub id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistEntry {
    pub path: String,
    pub track: Option<Track>,
}

/// Compact playlist payload: the track rows are interned as a
/// [`LibrarySnapshot`] and each entry is a link to one of its rows (or `None`
/// for a missing file).
#[derive(
    Debug, Clone, Default, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize,
)]
pub struct PlaylistSnapshot {
    #[serde(default)]
    pub tracks: LibrarySnapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<PlaylistEntryLink>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct PlaylistEntryLink {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<u32>,
}

/// Borrowed view of one playlist entry with its optional track resolved.
#[derive(Debug, Clone, Copy)]
pub struct PlaylistRow<'a> {
    snapshot: &'a PlaylistSnapshot,
    entry: &'a PlaylistEntryLink,
}

impl<'a> PlaylistRow<'a> {
    pub fn path(&self) -> &'a str {
        &self.entry.path
    }

    pub fn track(&self) -> Option<LibraryRow<'a>> {
        self.entry
            .track
            .and_then(|index| self.snapshot.tracks.row(index as usize))
    }
}

impl PlaylistSnapshot {
    /// Builds a compact playlist from the DB rows `(stored_path, track)`.
    pub fn from_items(items: Vec<(String, Option<Track>)>) -> Self {
        let mut tracks = Vec::new();
        let mut entries = Vec::with_capacity(items.len());
        for (path, track) in items {
            let track = track.map(|track| {
                let index = tracks.len() as u32;
                tracks.push(track);
                index
            });
            entries.push(PlaylistEntryLink { path, track });
        }
        Self {
            tracks: LibrarySnapshot::from_tracks(tracks),
            entries,
        }
    }

    /// Converts the legacy JSON shape returned by older daemons.
    pub fn from_legacy_entries(entries: Vec<PlaylistEntry>) -> Self {
        Self::from_items(
            entries
                .into_iter()
                .map(|entry| (entry.path, entry.track))
                .collect(),
        )
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<PlaylistRow<'_>> {
        self.entries.get(index).map(|entry| PlaylistRow {
            snapshot: self,
            entry,
        })
    }

    pub fn rows(&self) -> impl Iterator<Item = PlaylistRow<'_>> {
        self.entries.iter().map(move |entry| PlaylistRow {
            snapshot: self,
            entry,
        })
    }

    pub fn to_rkyv(&self) -> Result<Vec<u8>> {
        let mut buffer = Vec::new();
        self.to_rkyv_into(&mut buffer)?;
        Ok(buffer)
    }

    pub fn to_rkyv_into(&self, buffer: &mut Vec<u8>) -> Result<()> {
        buffer.clear();
        rkyv::api::high::to_bytes_in::<_, rkyv::rancor::Error>(self, &mut *buffer)
            .map_err(|error| Error::Other(format!("rkyv encode playlist: {error}")))?;
        Ok(())
    }

    pub fn from_rkyv(bytes: &[u8]) -> Result<Self> {
        rkyv::from_bytes::<Self, rkyv::rancor::Error>(bytes)
            .map_err(|error| Error::Other(format!("rkyv decode playlist: {error}")))
    }
}

/// Incremental `library.snapshot` answer when the client supplies
/// `since_revision`. A full snapshot carries `snapshot = Some(complete)` and
/// no removals; a delta carries only changed rows (or `None` when none changed)
/// plus removed paths.
#[derive(
    Debug, Clone, Default, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize,
)]
pub struct LibrarySync {
    pub revision: u64,
    pub full: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<LibrarySnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

impl LibrarySync {
    pub fn full(revision: u64, snapshot: LibrarySnapshot) -> Self {
        Self {
            revision,
            full: true,
            snapshot: Some(snapshot),
            removed: Vec::new(),
        }
    }

    pub fn to_rkyv(&self) -> Result<Vec<u8>> {
        let mut buffer = Vec::new();
        self.to_rkyv_into(&mut buffer)?;
        Ok(buffer)
    }

    pub fn to_rkyv_into(&self, buffer: &mut Vec<u8>) -> Result<()> {
        buffer.clear();
        rkyv::api::high::to_bytes_in::<_, rkyv::rancor::Error>(self, &mut *buffer)
            .map_err(|error| Error::Other(format!("rkyv encode sync: {error}")))?;
        Ok(())
    }

    pub fn from_rkyv(bytes: &[u8]) -> Result<Self> {
        rkyv::from_bytes::<Self, rkyv::rancor::Error>(bytes)
            .map_err(|error| Error::Other(format!("rkyv decode sync: {error}")))
    }
}

/// Result of `output.preferred`: the configured sink plus the node name it
/// currently resolves to, if the device is plugged in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputPreferenceStatus {
    #[serde(default)]
    pub preferred: Option<OutputPreference>,
    #[serde(default)]
    pub resolved: Option<String>,
}

/// One runtime album-reference projection (`track_refs` row).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceInfo {
    pub id: String,
    /// Virtual album-track path.
    pub path: String,
    pub manifest: String,
    pub album_dir: String,
    pub keeper: String,
    /// `active` or `invalid`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_detail: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub keeper_size: u64,
    #[serde(default)]
    pub keeper_mtime: i64,
    #[serde(default)]
    pub checked_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

/// `library.refs.list` answer: current DB reference projection plus revision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReferenceList {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub references: Vec<ReferenceInfo>,
}

/// Per-manifest status from the read-only `library.refs.verify` diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceManifestVerify {
    pub manifest: String,
    pub valid: bool,
    #[serde(default)]
    pub entries: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One manifest declaration resolved read-only against the filesystem and DB.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceVerifyEntry {
    pub manifest: String,
    pub id: String,
    pub path: String,
    pub keeper: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_detail: Option<String>,
    #[serde(default)]
    pub indexed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed_state: Option<String>,
    #[serde(default)]
    pub matches_db: bool,
}

/// Result of archiving applied organize/metadata journals: the journal JSON
/// files are moved to an `archive/` subdirectory, keeping audit history while
/// retiring rollback capability and slim cross-journal blockers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalArchiveResult {
    #[serde(default)]
    pub archived: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub archive_dir: String,
}

/// Read-only diagnostic report. Never rewrites manifests or DB rows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReferenceVerifyReport {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub manifests: Vec<ReferenceManifestVerify>,
    #[serde(default)]
    pub entries: Vec<ReferenceVerifyEntry>,
    /// DB reference rows no valid manifest declares (stale/ghost projection).
    #[serde(default)]
    pub db_only: Vec<ReferenceInfo>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub invalid: usize,
    #[serde(default)]
    pub missing_from_db: usize,
    #[serde(default)]
    pub db_mismatches: usize,
    #[serde(default)]
    pub problems: usize,
}

/// Explicit removal of one album reference declaration and its virtual row.
/// Never deletes or modifies the keeper audio file or any other manifest entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReferenceRemoveResult {
    pub id: String,
    pub path: String,
    pub keeper: String,
    pub manifest: String,
    #[serde(default)]
    pub manifest_updated: bool,
    #[serde(default)]
    pub manifest_deleted: bool,
    pub revision: u64,
}

pub use v1vid_tool::vocal::VocalClass;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VocalSource {
    Model,
    Manual,
}

impl VocalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Manual => "manual",
        }
    }
}

/// One row of `library.vocal.snapshot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocalEntry {
    pub path: String,
    pub class: VocalClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    pub source: VocalSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// Full vocal-classification map plus its independent revision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VocalSnapshot {
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<VocalEntry>,
}

/// Resolution state of `lyrics.lookup`. Only `pending` asks the caller to
/// retry; `missing`, `instrumental` and `invalid_reference` are terminal for
/// the current track path, so UIs do not keep polling IPC after a final miss.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricsState {
    Found,
    Pending,
    Missing,
    Instrumental,
    InvalidReference,
}

/// Result of `lyrics.lookup`: either a local/cached document or the reason a
/// lookup is still pending or has stopped without one. `lyrics.get` remains
/// the legacy document/null method for old clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsReply {
    pub state: LyricsState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<LyricDoc>,
}

impl LyricsReply {
    pub fn found(doc: LyricDoc) -> Self {
        Self {
            state: LyricsState::Found,
            doc: Some(doc),
        }
    }

    pub fn state(state: LyricsState) -> Self {
        Self { state, doc: None }
    }

    pub fn pending() -> Self {
        Self::state(LyricsState::Pending)
    }

    /// Only a pending background lookup is worth another IPC round trip.
    pub fn is_retryable(&self) -> bool {
        self.state == LyricsState::Pending && self.doc.is_none()
    }
}

/// One current album directory with its effective classification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumVocalEntry {
    /// Album directory path; used as the stable row key until the album moves.
    pub album_key: String,
    pub album_dir: String,
    pub album: String,
    pub artist: String,
    pub class: VocalClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    pub source: VocalSource,
    pub vocal_count: usize,
    pub instrumental_count: usize,
    pub unknown_count: usize,
    pub track_count: usize,
    /// Must be resolved by the user before the album can move automatically.
    pub needs_review: bool,
    pub reviewed: bool,
    pub cue: bool,
    /// Machine-readable gate: `cue_needs_manual`, `manual_conflict`,
    /// `needs_review` or absent when clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// Full album-level classification map plus its independent revision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AlbumVocalSnapshot {
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<AlbumVocalEntry>,
}

/// Which library rows `library.audio_test.analyze` should inspect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestScope {
    /// Explicit logical library paths from `paths`.
    #[default]
    Paths,
    /// Library rows whose declared sample rate is above 48 kHz.
    HighRate,
    /// Every library row.
    Library,
}

/// Analysis mode for the read-only audio-test job. Only `full` exists in A1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestMode {
    /// Stream the whole selected file/span.
    #[default]
    Full,
    /// Sample at most 12 × 4 s ranges (merged when short, including both ends)
    /// with partial coverage metadata; observation only.
    Quick,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioTestAnalyzeRequest {
    #[serde(default)]
    pub scope: AudioTestScope,
    #[serde(default)]
    pub mode: AudioTestMode,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioTestStatus {
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_id: Option<String>,
    #[serde(default)]
    pub report_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub total: usize,
    pub done: usize,
    pub analyzed: usize,
    #[serde(default)]
    pub skipped: usize,
    pub errors: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestEntryStatus {
    Ok,
    Skipped,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTestSpan {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One analyzed or failed library row in an audio-test report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTestEntry {
    pub entry_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_ms: Option<AudioTestSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_channels: Option<u32>,
    pub status: AudioTestEntryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<EvidenceReport>,
}

/// Shared report metadata. `calibrated` stays false and no target list is
/// emitted while the P1 calibration gate is closed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTestReportSummary {
    pub report_id: String,
    pub library_revision: u64,
    pub algorithm_version: String,
    pub mode: AudioTestMode,
    pub read_only: bool,
    pub calibrated: bool,
    pub complete: bool,
    pub created_at: u64,
    pub total: usize,
    pub analyzed: usize,
    #[serde(default)]
    pub skipped: usize,
    pub errors: usize,
}

/// Read-only report filter category. Filters only narrow the displayed list;
/// they never change stored evidence or enable targets/writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestCategory {
    #[default]
    All,
    Cliff,
    Mirror,
    Tone,
    Insufficient,
    Dsd,
    Skipped,
    Error,
}

/// Filter by the library's declared sample-rate quality (not a truth claim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestDeclaredQuality {
    #[default]
    All,
    /// Declared sample rate above 48 kHz (includes DSD bit clocks).
    HighRate,
    /// Declared sample rate at or below 48 kHz.
    Standard,
    Unknown,
    /// Declared sample rate differs from the observed evidence rate.
    Mismatch,
}

/// Client-side view ordering applied by the daemon before pagination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestSort {
    #[default]
    ReportOrder,
    /// Largest maximum band-limit cliff drop first; entries without cliffs last.
    MaxCliff,
    /// Declared sample rate descending, unknown last.
    DeclaredRate,
}

/// Read-only report view query. Empty/default means the complete report in
/// original order.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct AudioTestQuery {
    #[serde(default)]
    pub category: AudioTestCategory,
    #[serde(default)]
    pub declared_quality: AudioTestDeclaredQuality,
    #[serde(default)]
    pub sort: AudioTestSort,
    #[serde(default)]
    pub search: String,
}

impl AudioTestQuery {
    pub fn is_default(&self) -> bool {
        self.category == AudioTestCategory::All
            && self.declared_quality == AudioTestDeclaredQuality::All
            && self.sort == AudioTestSort::ReportOrder
            && self.search.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTestReportPage {
    pub report: AudioTestReportSummary,
    pub cursor: usize,
    pub entries: Vec<AudioTestEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<usize>,
    /// Entries matching `query` in the full report (before pagination).
    #[serde(default)]
    pub matched: usize,
    /// Query echoed by the daemon; old daemons omit it (deserializes to the
    /// default query), letting the UI detect unsupported filters.
    #[serde(default)]
    pub query: AudioTestQuery,
}

/// How `library.organize.*` builds a plan: one media file at a time or one
/// whole album directory at a time.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    Archive,
    RkyvSerialize,
    RkyvDeserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum OrganizeMode {
    #[default]
    File,
    Album,
}

impl OrganizeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Album => "album",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "file" | "track" | "tracks" => Some(Self::File),
            "album" | "albums" => Some(Self::Album),
            _ => None,
        }
    }
}

/// Result of one physical file considered by the organize planner.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    Archive,
    RkyvSerialize,
    RkyvDeserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum OrganizeAction {
    Move,
    Skip,
    Conflict,
}

/// A companion file (CUE sheet or LRC sidecar) that travels with an audio file.
#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize,
)]
pub struct OrganizePlanFile {
    pub source: String,
    pub target: String,
    /// `"cue"` or `"lrc"`.
    pub kind: String,
}

/// One audio media file in a dry-run move plan, with all CUE spans grouped.
#[derive(Debug, Clone, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct OrganizePlanEntry {
    pub source: String,
    pub target: String,
    pub action: OrganizeAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<VocalClass>,
    /// Destination bucket: `人声`, `纯音乐` or `未判定`.
    pub category: String,
    #[serde(default)]
    pub tracks: usize,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companions: Vec<OrganizePlanFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Machine-readable skip/gate code (for example `cue_needs_manual`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize,
)]
pub struct OrganizeSummary {
    pub movable: usize,
    pub skipped: usize,
    pub conflicts: usize,
    /// Physical files that would be renamed (audio + companions).
    pub files: usize,
    /// Indexed track rows that would be updated.
    pub tracks: usize,
    pub bytes: u64,
}

/// Read-only dry-run of a classification-based file move.
#[derive(Debug, Clone, Serialize, Deserialize, Archive, RkyvSerialize, RkyvDeserialize)]
pub struct OrganizePlan {
    #[serde(default)]
    pub mode: OrganizeMode,
    /// Digest of the plan; `library.organize.apply` refuses a stale token.
    pub token: String,
    /// Preview/conflict sample; oversized plans are compacted on the wire.
    pub entries: Vec<OrganizePlanEntry>,
    /// Total entry count before compaction (`entries` may be a subset).
    #[serde(default)]
    pub entries_total: usize,
    #[serde(default)]
    pub entries_truncated: bool,
    pub summary: OrganizeSummary,
    pub required_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_bytes: Option<u64>,
    pub space_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_error: Option<String>,
}

impl OrganizePlan {
    /// Serialize to the binary rkyv format used by
    /// `library.organize.plan_result` with `format = "rkyv"`.
    pub fn to_rkyv(&self) -> Result<Vec<u8>> {
        let mut buffer = Vec::new();
        self.to_rkyv_into(&mut buffer)?;
        Ok(buffer)
    }

    pub fn to_rkyv_into(&self, buffer: &mut Vec<u8>) -> Result<()> {
        buffer.clear();
        rkyv::api::high::to_bytes_in::<_, rkyv::rancor::Error>(self, &mut *buffer)
            .map_err(|error| Error::Other(format!("rkyv encode organize plan: {error}")))?;
        Ok(())
    }

    pub fn from_rkyv(bytes: &[u8]) -> Result<Self> {
        rkyv::from_bytes::<Self, rkyv::rancor::Error>(bytes)
            .map_err(|error| Error::Other(format!("rkyv decode organize plan: {error}")))
    }
}

/// Persistent move journal summary exposed to clients and `ctl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizeJournalSummary {
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied` or `rolled_back`.
    pub state: String,
    pub files: usize,
    pub tracks: usize,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Background move/rollback progress and available rollback journal.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrganizeStatus {
    pub running: bool,
    /// Async plan job owns the planning/result slot.
    #[serde(default)]
    pub planning: bool,
    /// `plan`, `apply`, `rollback` or `recover` while a job is active.
    #[serde(default)]
    pub operation: Option<String>,
    pub total: usize,
    pub done: usize,
    pub moved: usize,
    pub errors: usize,
    pub current: Option<String>,
    pub last_error: Option<String>,
    pub journal_id: Option<String>,
    #[serde(default)]
    pub last_journal: Option<OrganizeJournalSummary>,
    #[serde(default)]
    pub rollback_journal: Option<OrganizeJournalSummary>,
}

/// Text/cover fields that metadata completion may fill in an audio file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    TrackNo,
    DiscNo,
    Year,
    Genre,
    Cover,
}

impl MetadataField {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::AlbumArtist => "album_artist",
            Self::TrackNo => "track_no",
            Self::DiscNo => "disc_no",
            Self::Year => "year",
            Self::Genre => "genre",
            Self::Cover => "cover",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "title" => Some(Self::Title),
            "artist" => Some(Self::Artist),
            "album" => Some(Self::Album),
            "album_artist" | "albumartist" | "album-artist" => Some(Self::AlbumArtist),
            "track_no" | "track" | "tracknumber" | "track_number" => Some(Self::TrackNo),
            "disc_no" | "disc" | "discnumber" | "disc_number" => Some(Self::DiscNo),
            "year" | "date" => Some(Self::Year),
            "genre" => Some(Self::Genre),
            "cover" => Some(Self::Cover),
            _ => None,
        }
    }
}

/// Where a metadata proposal came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MetadataSource {
    Local,
    Deezer,
    Itunes,
    Qq,
    Acoustid,
}

impl MetadataSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Deezer => "deezer",
            Self::Itunes => "itunes",
            Self::Qq => "qq",
            Self::Acoustid => "acoustid",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Self::Local),
            "deezer" => Some(Self::Deezer),
            "itunes" => Some(Self::Itunes),
            "qq" => Some(Self::Qq),
            "acoustid" => Some(Self::Acoustid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MetadataAction {
    Apply,
    Skip,
}

fn metadata_default_embed_cover() -> bool {
    true
}

fn metadata_default_min_score() -> f32 {
    0.72
}

/// Options for `library.metadata.plan`. Network providers are only queried
/// when explicitly listed in `sources`; `local` never touches the network.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetadataPlanOptions {
    #[serde(default)]
    pub sources: Vec<MetadataSource>,
    #[serde(default = "metadata_default_min_score")]
    pub min_score: f32,
    #[serde(default)]
    pub overwrite: Vec<MetadataField>,
    #[serde(default = "metadata_default_embed_cover")]
    pub embed_cover: bool,
    #[serde(default)]
    pub sidecar: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<String>,
}

impl Default for MetadataPlanOptions {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            min_score: metadata_default_min_score(),
            overwrite: Vec::new(),
            embed_cover: true,
            sidecar: false,
            only: None,
        }
    }
}

impl MetadataPlanOptions {
    pub fn effective_sources(&self) -> Vec<MetadataSource> {
        if self.sources.is_empty() {
            vec![MetadataSource::Local]
        } else {
            self.sources.clone()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataInventoryFieldCounts {
    #[serde(default)]
    pub title: usize,
    #[serde(default)]
    pub artist: usize,
    #[serde(default)]
    pub album: usize,
    #[serde(default)]
    pub album_artist: usize,
    #[serde(default)]
    pub track_no: usize,
    #[serde(default)]
    pub disc_no: usize,
    #[serde(default)]
    pub year: usize,
    #[serde(default)]
    pub genre: usize,
    #[serde(default)]
    pub cover: usize,
}

impl MetadataInventoryFieldCounts {
    pub fn add(&mut self, other: &Self) {
        self.title += other.title;
        self.artist += other.artist;
        self.album += other.album;
        self.album_artist += other.album_artist;
        self.track_no += other.track_no;
        self.disc_no += other.disc_no;
        self.year += other.year;
        self.genre += other.genre;
        self.cover += other.cover;
    }

    pub fn total(&self) -> usize {
        self.title
            + self.artist
            + self.album
            + self.album_artist
            + self.track_no
            + self.disc_no
            + self.year
            + self.genre
            + self.cover
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataInventoryFolder {
    pub folder: String,
    pub files: usize,
    pub missing: MetadataInventoryFieldCounts,
    pub writable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
}

/// Read-only local audit of tag/cover gaps. Never touches the network or files.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetadataInventory {
    pub files: usize,
    pub folders: usize,
    pub missing: MetadataInventoryFieldCounts,
    #[serde(default)]
    pub folders_detail: Vec<MetadataInventoryFolder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataCandidate {
    pub artist: String,
    pub album: String,
    #[serde(default)]
    pub date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_source: Option<String>,
    #[serde(default)]
    pub track_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataFieldChange {
    pub field: MetadataField,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    /// Existing pair total (for TrackNo/DiscNo) when the number itself is
    /// missing, so rollback can restore `TRACKTOTAL`/`DISCTOTAL`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_total: Option<String>,
    pub new: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataCoverPlan {
    /// `embed` or `sidecar`.
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataFilePlan {
    pub path: String,
    pub format: String,
    pub writable: bool,
    #[serde(default)]
    pub changes: Vec<MetadataFieldChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<MetadataCoverPlan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataPlanEntry {
    pub folder: String,
    pub action: MetadataAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<MetadataSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<MetadataCandidate>,
    #[serde(default)]
    pub files: Vec<MetadataFilePlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetadataSummary {
    pub albums: usize,
    pub proposed_albums: usize,
    pub files: usize,
    pub changed_files: usize,
    pub field_changes: usize,
    pub covers: usize,
    pub skipped: usize,
    pub ambiguous: usize,
    pub unsupported: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataPlan {
    pub token: String,
    pub options: MetadataPlanOptions,
    pub summary: MetadataSummary,
    pub entries: Vec<MetadataPlanEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataFailure {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataJournalSummary {
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied`, `rolling_back` or `rolled_back`.
    pub state: String,
    pub files: usize,
    pub fields: usize,
    pub covers: usize,
    /// Files that failed to write/rollback; successful files in the same
    /// journal were still kept (partial apply).
    #[serde(default)]
    pub failed: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<MetadataFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetadataStatus {
    pub running: bool,
    /// Async metadata plan job owns the planning/result slot.
    #[serde(default)]
    pub planning: bool,
    /// `inventory`, `plan`, `apply`, `rollback`, or `recovery`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Overall progress units (plan/inventory use 1000; file jobs use counts).
    pub total: usize,
    pub done: usize,
    /// Current stage/step progress within `operation`.
    #[serde(default)]
    pub stage_done: usize,
    #[serde(default)]
    pub stage_total: usize,
    pub changed: usize,
    pub errors: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_journal: Option<MetadataJournalSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_journal: Option<MetadataJournalSummary>,
}

/// Options for the read-only `library.slim.analyze` pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimAnalyzeOptions {
    /// Run the local acoustic fingerprint check on metadata/duration buckets.
    #[serde(default = "slim_default_fingerprint")]
    pub fingerprint: bool,
    /// `lossless` (`LosslessFirst`) or `bitrate` (`BitrateFirst`).
    #[serde(default = "slim_default_quality")]
    pub quality_preference: String,
}

fn slim_default_fingerprint() -> bool {
    true
}

fn slim_default_quality() -> String {
    "lossless".into()
}

impl Default for SlimAnalyzeOptions {
    fn default() -> Self {
        Self {
            fingerprint: true,
            quality_preference: slim_default_quality(),
        }
    }
}

/// Evidence tier of one slimming candidate group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlimKind {
    ExactFile,
    AudioIdentical,
    SameSongVariant,
    CrossAlbum,
    Hardlink,
    Review,
}

impl SlimKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExactFile => "exact_file",
            Self::AudioIdentical => "audio_identical",
            Self::SameSongVariant => "same_song_variant",
            Self::CrossAlbum => "cross_album",
            Self::Hardlink => "hardlink",
            Self::Review => "review",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlimConfidence {
    Strong,
    Medium,
    Low,
}

/// Machine-readable reason/conflict with an optional human-readable detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimNote {
    pub code: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl SlimNote {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }
}

/// One physical file in a read-only slimming group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quality_label: String,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_no: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc_no: Option<u32>,
    #[serde(default)]
    pub has_cover: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocal_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocal_source: Option<String>,
    /// Estimated upper spectral-energy edge in kHz (advisory quality hint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectral_ceiling_khz: Option<f32>,
    /// Human-readable quality note, e.g. an early high-frequency cutoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_hint: Option<String>,
    /// Recommended keeper under the selected quality preference (read-only hint).
    #[serde(default)]
    pub keeper: bool,
}

/// One group of duplicate/possible-duplicate files from a read-only pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimGroup {
    pub id: String,
    pub kind: SlimKind,
    pub confidence: SlimConfidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeper: Option<String>,
    pub entries: Vec<SlimEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<SlimNote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<SlimNote>,
    /// Estimated bytes of non-keeper files in this group; zero for report-only
    /// groups. This is a plan estimate, not a disk-space guarantee.
    #[serde(default)]
    pub bytes_reclaimable: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlimSummary {
    pub tracks_scanned: usize,
    pub files_hashed: usize,
    pub pcm_hashed: usize,
    pub fingerprints_computed: usize,
    pub fingerprints_cached: usize,
    pub skipped_cue: usize,
    /// Virtual album-reference rows skipped by read-only analysis.
    #[serde(default)]
    pub skipped_reference: usize,
    pub skipped_missing: usize,
    pub skipped_symlink: usize,
    pub skipped_invalid: usize,
    pub errors: usize,
    pub groups: usize,
    pub exact_files: usize,
    pub audio_identical: usize,
    pub same_song_variants: usize,
    pub cross_album: usize,
    pub hardlinks: usize,
    pub review: usize,
    pub bytes_reclaimable: u64,
}

/// Result of one read-only `library.slim.analyze` pass. No files or DB rows
/// are changed by this pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimResult {
    #[serde(default = "slim_default_read_only")]
    pub read_only: bool,
    #[serde(default)]
    pub revision: u64,
    pub options: SlimAnalyzeOptions,
    #[serde(default)]
    pub summary: SlimSummary,
    #[serde(default)]
    pub groups: Vec<SlimGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn slim_default_read_only() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlimStatus {
    pub running: bool,
    #[serde(default)]
    pub result_ready: bool,
    #[serde(default)]
    pub cancelled: bool,
    /// `analyze`, `apply`, `rollback`, or `recovery`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// `snapshot`, `hash`, `pcm`, `fingerprint`, `compare`, or absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub total: usize,
    pub done: usize,
    /// Number of files moved to quarantine / restored during apply or rollback.
    #[serde(default)]
    pub moved: usize,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_journal: Option<SlimJournalSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_journal: Option<SlimJournalSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimJournalSummary {
    pub id: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub files: usize,
    pub moved: usize,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One explicitly selected removal: `remove` is quarantined, `keeper` stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimRemoval {
    pub remove: String,
    pub keeper: String,
    /// Opt in to keeping the removed album entry as a v1vid-only album
    /// reference virtual track backed by `keeper`. Defaults to off.
    #[serde(default)]
    pub preserve_album_entry: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimPlanRequest {
    #[serde(default)]
    pub removals: Vec<SlimRemoval>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimPlanEntry {
    pub remove: String,
    pub keeper: String,
    pub group_id: String,
    pub kind: SlimKind,
    pub size: u64,
    pub keeper_size: u64,
    pub hash: String,
    pub keeper_hash: String,
    pub quarantine_path: String,
    pub playlist_items: usize,
    /// Whether this entry will add an album reference manifest declaration
    /// instead of simply disappearing from the library.
    #[serde(default)]
    pub preserve_album_entry: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_manifest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_id: Option<String>,
    #[serde(default)]
    pub manifest_exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimPlanConflict {
    pub path: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlimPlanSummary {
    pub files: usize,
    pub bytes: u64,
    pub conflicts: usize,
    pub playlist_items: usize,
    /// Entries opting into album-entry preservation via reference manifests.
    #[serde(default)]
    pub preserve_entries: usize,
    /// Distinct album manifests to be created/updated by this plan.
    #[serde(default)]
    pub manifest_updates: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimPlan {
    pub revision: u64,
    /// Empty when any conflict blocks the plan.
    pub token: String,
    pub entries: Vec<SlimPlanEntry>,
    pub conflicts: Vec<SlimPlanConflict>,
    pub summary: SlimPlanSummary,
    pub quarantine_root: String,
}

/// Selects one or more applied journals whose quarantined files should be
/// permanently deleted. `all` covers every currently applied operation; an
/// explicit `ids` list covers only those operations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlimPurgeRequest {
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub all: bool,
}

/// One quarantined file shown in the cleanup preview. `status` is based on
/// lightweight metadata inspection (`present`, `missing`, `size_changed`,
/// `not_regular`, `unreadable` or `purged`); the full SHA-256 is checked when
/// `library.slim.quarantine.plan` builds a purge token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimQuarantineEntry {
    pub journal_id: String,
    pub remove_path: String,
    pub quarantine_path: String,
    pub size: u64,
    #[serde(default)]
    pub hash: String,
    pub state: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One operation journal as shown by the quarantine/cleanup preview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimQuarantineOperation {
    pub id: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub files: usize,
    pub moved: usize,
    pub bytes: u64,
    /// Regular quarantine files currently present on disk.
    #[serde(default)]
    pub quarantined_files: usize,
    /// Sum of the actual bytes of present regular quarantine files.
    #[serde(default)]
    pub quarantined_bytes: u64,
    #[serde(default)]
    pub purgeable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub entries: Vec<SlimQuarantineEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlimQuarantineList {
    /// Newest operation first.
    #[serde(default)]
    pub operations: Vec<SlimQuarantineOperation>,
    #[serde(default)]
    pub total_files: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub purgeable_files: usize,
    #[serde(default)]
    pub purgeable_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimPurgePlanEntry {
    pub journal_id: String,
    pub remove_path: String,
    pub quarantine_path: String,
    pub size: u64,
    pub hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlimPurgePlanSummary {
    pub operations: usize,
    pub files: usize,
    pub bytes: u64,
    pub conflicts: usize,
}

/// Dry-run preview for permanent quarantine deletion. The token is bound to
/// the selected journals, their checksums and each quarantined file's
/// path/size/SHA-256, and is consumed by one confirmed purge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlimPurgePlan {
    pub quarantine_root: String,
    /// Empty when any conflict blocks the purge.
    pub token: String,
    pub ids: Vec<String>,
    pub entries: Vec<SlimPurgePlanEntry>,
    pub conflicts: Vec<SlimPlanConflict>,
    pub summary: SlimPurgePlanSummary,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_snapshot_interns_repeated_strings_and_restores_rows() {
        let track = Track {
            path: "/music/a.flac".into(),
            title: "A".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: Some("Album Artist".into()),
            track_no: Some(3),
            disc_no: Some(1),
            duration_ms: 123_000,
            bitrate: Some(950),
            sample_rate: Some(44_100),
            channels: Some(2),
            codec: Some("Flac".into()),
            cover_path: Some("/covers/a.jpg".into()),
            size: 456,
            media_path: Some("/music/a.flac".into()),
            ..Track::default()
        };
        let snapshot = LibrarySnapshot::from_tracks(vec![track.clone(), track]);
        assert_eq!(snapshot.strings.len(), 6);
        assert_eq!(snapshot.tracks.len(), 2);
        assert_eq!(snapshot.tracks[0].artist, snapshot.tracks[1].artist);
        assert!(snapshot.tracks[0].artist.is_some());
        assert!(snapshot.tracks[0].album_artist.is_some());

        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains("replaygain"), "{json}");
        assert!(!json.contains("cue_"), "{json}");

        let row = snapshot.row(0).unwrap();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(row.path(), "/music/a.flac");
        assert_eq!(row.title(), "A");
        assert_eq!(row.artist(), "Artist");
        assert_eq!(row.album(), "Album");
        assert_eq!(row.album_artist(), Some("Album Artist"));
        assert_eq!(row.track_no(), Some(3));
        assert_eq!(row.disc_no(), Some(1));
        assert_eq!(row.duration_ms(), 123_000);
        assert_eq!(row.bitrate(), Some(950));
        assert_eq!(row.sample_rate(), Some(44_100));
        assert_eq!(row.channels(), Some(2));
        assert_eq!(row.codec(), Some("Flac"));
        assert_eq!(row.cover_path(), Some("/covers/a.jpg"));
        assert_eq!(row.media_path(), Some("/music/a.flac"));
        assert_eq!(row.size(), 456);
    }

    #[test]
    fn playlist_snapshot_links_tracks_and_handles_missing_files() {
        let track = Track {
            path: "/music/a.flac".into(),
            title: "A".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            codec: Some("Flac".into()),
            duration_ms: 12_000,
            ..Track::default()
        };
        let snapshot = PlaylistSnapshot::from_items(vec![
            ("/music/a.flac".into(), Some(track)),
            ("/music/missing.flac".into(), None),
        ]);
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot.rows().count(), 2);
        let first = snapshot.row(0).unwrap();
        assert_eq!(first.path(), "/music/a.flac");
        let track = first.track().unwrap();
        assert_eq!(track.title(), "A");
        assert_eq!(track.duration_ms(), 12_000);
        let missing = snapshot.row(1).unwrap();
        assert_eq!(missing.path(), "/music/missing.flac");
        assert!(missing.track().is_none());

        let bytes = snapshot.to_rkyv().unwrap();
        let restored = PlaylistSnapshot::from_rkyv(&bytes).unwrap();
        assert_eq!(
            serde_json::to_value(&restored).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );
        assert!(restored.row(0).unwrap().track().is_some());

        let legacy = PlaylistSnapshot::from_legacy_entries(vec![PlaylistEntry {
            path: "/music/missing.flac".into(),
            track: None,
        }]);
        assert_eq!(legacy.len(), 1);
        assert!(legacy.row(0).unwrap().track().is_none());
        assert!(PlaylistSnapshot::from_rkyv(&bytes[..bytes.len() / 2]).is_err());
    }

    #[test]
    fn rkyv_snapshot_round_trips_and_rejects_bad_bytes() {
        let track = Track {
            path: "/music/a.flac".into(),
            title: "A".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: Some("Album Artist".into()),
            track_no: Some(3),
            disc_no: Some(1),
            duration_ms: 123_000,
            bitrate: Some(950),
            sample_rate: Some(44_100),
            channels: Some(2),
            codec: Some("Flac".into()),
            cover_path: Some("/covers/a.jpg".into()),
            size: 456,
            media_path: Some("/music/a.flac".into()),
            ..Track::default()
        };
        let snapshot = LibrarySnapshot::from_tracks(vec![track]);
        let bytes = snapshot.to_rkyv().unwrap();
        let restored = LibrarySnapshot::from_rkyv(&bytes).unwrap();
        assert_eq!(
            serde_json::to_value(&restored).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );
        assert_eq!(restored.row(0).unwrap().artist(), "Artist");

        assert!(LibrarySnapshot::from_rkyv(&[]).is_err());
        assert!(LibrarySnapshot::from_rkyv(&bytes[..bytes.len() / 2]).is_err());
        assert!(LibrarySnapshot::from_rkyv(&[0xFF; 32]).is_err());
    }

    #[test]
    fn empty_text_stays_none_and_restores_empty_strings() {
        let track = Track {
            path: "/music/b.flac".into(),
            ..Track::default()
        };
        let snapshot = LibrarySnapshot::from_tracks(vec![track]);
        assert!(snapshot.strings.is_empty());
        assert_eq!(snapshot.tracks[0].artist, None);
        assert_eq!(snapshot.tracks[0].codec, None);

        let row = snapshot.row(0).unwrap();
        assert_eq!(row.path(), "/music/b.flac");
        assert!(row.artist().is_empty());
        assert!(row.album().is_empty());
        assert_eq!(row.album_artist(), None);
        assert_eq!(row.codec(), None);
        assert_eq!(row.media_path(), None);
    }

    fn compact_artist(
        path: &str,
        title: &str,
        artist: &str,
        album: &str,
        duration_ms: u64,
    ) -> Track {
        Track {
            path: path.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration_ms,
            ..Track::default()
        }
    }

    #[test]
    fn library_sync_round_trips_rkyv_and_json() {
        let snapshot = LibrarySnapshot::from_tracks(vec![compact_artist(
            "/music/a.flac",
            "A",
            "Artist",
            "Album",
            12_000,
        )]);
        let sync = LibrarySync {
            revision: 7,
            full: false,
            snapshot: Some(snapshot.clone()),
            removed: vec!["/music/gone.flac".into()],
        };

        let bytes = sync.to_rkyv().unwrap();
        let restored = LibrarySync::from_rkyv(&bytes).unwrap();
        assert_eq!(restored.revision, 7);
        assert!(!restored.full);
        assert_eq!(restored.removed, ["/music/gone.flac"]);
        let row = restored.snapshot.as_ref().unwrap().row(0).unwrap();
        assert_eq!(row.path(), "/music/a.flac");
        assert_eq!(row.artist(), "Artist");
        assert!(LibrarySync::from_rkyv(&[]).is_err());
        assert!(LibrarySync::from_rkyv(&bytes[..bytes.len() / 2]).is_err());

        let json = serde_json::to_value(&sync).unwrap();
        let parsed: LibrarySync = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.revision, 7);
        assert_eq!(parsed.removed, ["/music/gone.flac"]);
        assert!(parsed.snapshot.is_some());

        let empty = LibrarySync {
            revision: 8,
            full: false,
            snapshot: None,
            removed: Vec::new(),
        };
        let compact = serde_json::to_string(&empty).unwrap();
        assert!(!compact.contains("snapshot"), "{compact}");
        assert!(!compact.contains("removed"), "{compact}");
        let parsed: LibrarySync = serde_json::from_str(&compact).unwrap();
        assert_eq!(parsed.revision, 8);
        assert!(!parsed.full);
        assert!(parsed.snapshot.is_none());
        assert!(parsed.removed.is_empty());
    }

    #[test]
    fn merge_delta_remaps_strings_and_updates_paths_in_place() {
        let a = compact_artist("/music/a.flac", "A", "Shared", "Album A", 10_000);
        let b = compact_artist("/music/b.flac", "B", "Shared", "Album B", 10_000);
        let mut merged = LibrarySnapshot::from_tracks(vec![a, b]);

        let updated_b = compact_artist("/music/b.flac", "B2", "New Artist", "Album B", 20_000);
        let c = compact_artist("/music/c.flac", "C", "Shared", "Album A", 30_000);
        let update = LibrarySnapshot::from_tracks(vec![updated_b, c]);
        merged.merge_delta(update, &["/music/a.flac".into()]);

        assert_eq!(merged.len(), 2);
        let first = merged.row(0).unwrap();
        assert_eq!(first.path(), "/music/b.flac");
        assert_eq!(first.title(), "B2");
        assert_eq!(first.artist(), "New Artist");
        assert_eq!(first.album(), "Album B");
        assert_eq!(first.duration_ms(), 20_000);
        let second = merged.row(1).unwrap();
        assert_eq!(second.path(), "/music/c.flac");
        assert_eq!(second.artist(), "Shared");
        assert_eq!(second.album(), "Album A");

        assert_eq!(
            merged
                .strings
                .iter()
                .filter(|value| *value == "Shared")
                .count(),
            1
        );
        assert_eq!(
            merged
                .strings
                .iter()
                .filter(|value| *value == "Album A")
                .count(),
            1
        );
        assert_eq!(merged.strings.len(), 4);
    }

    #[test]
    fn merge_delta_lets_updates_win_and_handles_empty_or_removal_only() {
        let a = compact_artist("/music/a.flac", "A", "Artist", "Album", 10_000);
        let b = compact_artist("/music/b.flac", "B", "Artist", "Album", 10_000);
        let mut merged = LibrarySnapshot::from_tracks(vec![a, b]);

        let replaced_b = compact_artist("/music/b.flac", "B replaced", "Artist", "Album", 20_000);
        let update = LibrarySnapshot::from_tracks(vec![replaced_b]);
        merged.merge_delta(update, &["/music/b.flac".into()]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged.row(1).unwrap().path(), "/music/b.flac");
        assert_eq!(merged.row(1).unwrap().title(), "B replaced");

        let before = serde_json::to_value(&merged).unwrap();
        merged.merge_delta(LibrarySnapshot::default(), &[]);
        assert_eq!(serde_json::to_value(&merged).unwrap(), before);

        merged.merge_delta(LibrarySnapshot::default(), &["/music/a.flac".into()]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged.row(0).unwrap().path(), "/music/b.flac");
        assert_eq!(merged.row(0).unwrap().duration_ms(), 20_000);
    }

    #[test]
    fn rkyv_encoding_reuses_the_callers_buffer_without_appending() {
        let track = compact_artist("/music/a.flac", "A", "Artist", "Album", 12_000);
        let snapshot = LibrarySnapshot::from_tracks(vec![track]);
        let playlist = PlaylistSnapshot::from_items(vec![(
            "/music/a.flac".into(),
            Some(compact_artist(
                "/music/a.flac",
                "A",
                "Artist",
                "Album",
                12_000,
            )),
        )]);
        let sync = LibrarySync {
            revision: 7,
            full: false,
            snapshot: Some(snapshot.clone()),
            removed: vec!["/music/gone.flac".into()],
        };

        let mut buffer = Vec::with_capacity(4096);
        buffer.extend_from_slice(b"stale bytes from a previous response");
        let pointer = buffer.as_ptr();

        snapshot.to_rkyv_into(&mut buffer).unwrap();
        assert_eq!(buffer.as_ptr(), pointer);
        assert_eq!(buffer, snapshot.to_rkyv().unwrap());
        assert_eq!(LibrarySnapshot::from_rkyv(&buffer).unwrap().len(), 1);

        playlist.to_rkyv_into(&mut buffer).unwrap();
        assert_eq!(buffer.as_ptr(), pointer);
        assert_eq!(buffer, playlist.to_rkyv().unwrap());
        assert!(PlaylistSnapshot::from_rkyv(&buffer).is_ok());

        sync.to_rkyv_into(&mut buffer).unwrap();
        assert_eq!(buffer.as_ptr(), pointer);
        assert_eq!(buffer, sync.to_rkyv().unwrap());
        let restored = LibrarySync::from_rkyv(&buffer).unwrap();
        assert_eq!(restored.revision, 7);
        assert_eq!(restored.removed, ["/music/gone.flac"]);
    }
}
