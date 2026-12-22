use std::collections::HashMap;

use rkyv::{Archive, Deserialize as RkyvDeserialize, Serialize as RkyvSerialize};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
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

    pub fn media(&self) -> &'a str {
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
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(self)
            .map_err(|error| Error::Other(format!("rkyv encode snapshot: {error}")))?;
        Ok(bytes.into_vec())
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
            });
        }

        Self {
            strings: strings.into_strings(),
            tracks: rows,
        }
    }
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
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(self)
            .map_err(|error| Error::Other(format!("rkyv encode playlist: {error}")))?;
        Ok(bytes.into_vec())
    }

    pub fn from_rkyv(bytes: &[u8]) -> Result<Self> {
        rkyv::from_bytes::<Self, rkyv::rancor::Error>(bytes)
            .map_err(|error| Error::Other(format!("rkyv decode playlist: {error}")))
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
}
