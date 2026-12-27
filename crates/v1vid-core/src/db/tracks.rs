//! Track rows.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Rows, params};

use crate::api::dto::{LibrarySnapshot, LibraryTrack, SnapshotInterner};
use crate::error::{Error, Result};
use crate::model::Track;

use crate::db::{Db, row_to_track};

/// Column list shared by the static SQL queries below. Kept in one macro so
/// `concat!` can build every query at compile time instead of allocating a
/// formatted SQL string on each lookup.
macro_rules! track_cols {
    () => {
        "id, path, title, artist, album, album_artist, track_no, disc_no, year, genre, duration_ms, bitrate, sample_rate, channels, codec, cover_path, size, mtime, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, lufs, lufs_peak, album_lufs, album_lufs_peak, media_path, cue_start_ms, cue_end_ms"
    };
}

const LIST_TRACKS_SQL: &str = concat!(
    "SELECT ",
    track_cols!(),
    " FROM tracks ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_no, track_no, title"
);
macro_rules! snapshot_cols {
    () => {
        "t.path, t.title, t.artist, t.album, t.album_artist, t.track_no, t.disc_no,
         t.duration_ms, t.bitrate, t.sample_rate, t.channels, t.codec, t.cover_path, t.size,
         t.media_path,
         CASE WHEN r.id IS NOT NULL AND NOT (r.state = 'invalid' AND r.invalid_code = 'virtual_collision')
              THEN r.state END,
         CASE WHEN r.id IS NOT NULL AND r.state = 'active' THEN r.keeper_path END,
         CASE WHEN r.id IS NOT NULL AND NOT (r.state = 'invalid' AND r.invalid_code = 'virtual_collision')
              THEN r.invalid_code END"
    };
}

/// Only the columns `LibrarySnapshot` carries, in the same order as the full
/// list query, so the snapshot query never materializes a full `Track`.
const LIBRARY_SNAPSHOT_SQL: &str = concat!(
    "SELECT ",
    snapshot_cols!(),
    " FROM tracks AS t LEFT JOIN track_refs AS r ON r.virtual_path = t.path
      ORDER BY t.artist COLLATE NOCASE, t.album COLLATE NOCASE, t.disc_no, t.track_no, t.title"
);
/// Same row shape as `LIBRARY_SNAPSHOT_SQL`, restricted to rows changed after
/// the client's revision.
const DELTA_LIBRARY_SNAPSHOT_SQL: &str = concat!(
    "SELECT ",
    snapshot_cols!(),
    " FROM tracks AS t LEFT JOIN track_refs AS r ON r.virtual_path = t.path
      WHERE t.library_rev > ?1
      ORDER BY t.artist COLLATE NOCASE, t.album COLLATE NOCASE, t.disc_no, t.track_no, t.title"
);
const SEARCH_TRACKS_SQL: &str = concat!(
    "SELECT ",
    track_cols!(),
    " FROM tracks WHERE title LIKE ?1 OR artist LIKE ?1 OR album LIKE ?1 OR path LIKE ?1 OR media_path LIKE ?1 ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_no, track_no, title"
);
const GET_TRACK_SQL: &str = concat!("SELECT ", track_cols!(), " FROM tracks WHERE id = ?1");
const TRACK_BY_PATH_SQL: &str = concat!("SELECT ", track_cols!(), " FROM tracks WHERE path = ?1");
const SPANS_FOR_MEDIA_SQL: &str = concat!(
    "SELECT ",
    track_cols!(),
    " FROM tracks WHERE media_path = ?1 ORDER BY track_no, id"
);

const UPSERT: &str = r#"
INSERT INTO tracks (
    path, title, artist, album, album_artist, track_no, disc_no, year, genre,
    duration_ms, bitrate, sample_rate, channels, codec, cover_path, size, mtime,
    rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak,
    media_path, cue_start_ms, cue_end_ms, library_rev
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
ON CONFLICT(path) DO UPDATE SET
    title = excluded.title,
    artist = excluded.artist,
    album = excluded.album,
    album_artist = excluded.album_artist,
    track_no = excluded.track_no,
    disc_no = excluded.disc_no,
    year = excluded.year,
    genre = excluded.genre,
    duration_ms = excluded.duration_ms,
    bitrate = excluded.bitrate,
    sample_rate = excluded.sample_rate,
    channels = excluded.channels,
    codec = excluded.codec,
    cover_path = excluded.cover_path,
    size = excluded.size,
    mtime = excluded.mtime,
    rg_track_gain = excluded.rg_track_gain,
    rg_track_peak = excluded.rg_track_peak,
    rg_album_gain = excluded.rg_album_gain,
    rg_album_peak = excluded.rg_album_peak,
    media_path = excluded.media_path,
    cue_start_ms = excluded.cue_start_ms,
    cue_end_ms = excluded.cue_end_ms,
    library_rev = excluded.library_rev
RETURNING id
"#;

/// Allocates the next persistent library revision inside the caller's write
/// transaction.
fn allocate_revision(conn: &Connection) -> Result<u64> {
    allocate_revision_pub(conn)
}

/// Same allocator for sibling db modules that write inside a transaction.
pub(super) fn allocate_revision_pub(conn: &Connection) -> Result<u64> {
    let revision: i64 = conn.query_row(
        "UPDATE library_state SET revision = revision + 1 WHERE id = 1 RETURNING revision",
        [],
        |row| row.get(0),
    )?;
    Ok(revision.max(0) as u64)
}

/// One upsert on a connection or an open transaction.
pub(super) fn upsert_row(
    conn: &rusqlite::Connection,
    track: &Track,
    library_rev: u64,
) -> Result<i64> {
    let id = conn.query_row(
        UPSERT,
        params![
            track.path,
            track.title,
            track.artist,
            track.album,
            track.album_artist,
            track.track_no,
            track.disc_no,
            track.year,
            track.genre,
            track.duration_ms as i64,
            track.bitrate,
            track.sample_rate,
            track.channels,
            track.codec,
            track.cover_path.as_deref(),
            track.size as i64,
            track.mtime,
            track.replaygain_track_gain,
            track.replaygain_track_peak,
            track.replaygain_album_gain,
            track.replaygain_album_peak,
            track.media_path.as_deref(),
            track.cue_start_ms.map(|value| value as i64),
            track.cue_end_ms.map(|value| value as i64),
            library_rev as i64,
        ],
        |row| row.get(0),
    )?;
    Ok(id)
}

pub(crate) struct LibrarySyncData {
    pub(crate) revision: u64,
    pub(crate) full: bool,
    pub(crate) snapshot: LibrarySnapshot,
    pub(crate) removed: Vec<String>,
}

fn read_snapshot_rows(rows: &mut Rows<'_>) -> Result<LibrarySnapshot> {
    let mut strings = SnapshotInterner::new();
    let mut tracks = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        let title: String = row.get(1)?;
        let artist_value: String = row.get(2)?;
        let artist = strings.intern(&artist_value);
        let album_value: String = row.get(3)?;
        let album = strings.intern(&album_value);
        let album_artist_value: Option<String> = row.get(4)?;
        let album_artist = album_artist_value
            .as_deref()
            .and_then(|value| strings.intern(value));
        let track_no = row.get::<_, Option<i64>>(5)?.map(|value| value as u32);
        let disc_no = row.get::<_, Option<i64>>(6)?.map(|value| value as u32);
        let duration_ms = row.get::<_, i64>(7)?.max(0) as u64;
        let bitrate = row.get::<_, Option<i64>>(8)?.map(|value| value as u32);
        let sample_rate = row.get::<_, Option<i64>>(9)?.map(|value| value as u32);
        let channels = row.get::<_, Option<i64>>(10)?.map(|value| value as u32);
        let codec_value: Option<String> = row.get(11)?;
        let codec = codec_value
            .as_deref()
            .and_then(|value| strings.intern(value));
        let cover_value: Option<String> = row.get(12)?;
        let cover_path = cover_value
            .as_deref()
            .and_then(|value| strings.intern(value));
        let size = row.get::<_, i64>(13)?.max(0) as u64;
        let media_value: Option<String> = row.get(14)?;
        let media_path = media_value
            .as_deref()
            .and_then(|value| strings.intern(value));
        let reference_state: Option<String> = row.get(15)?;
        let reference_keeper_value: Option<String> = row.get(16)?;
        let reference_keeper = reference_keeper_value
            .as_deref()
            .and_then(|value| strings.intern(value));
        let reference_invalid_code: Option<String> = row.get(17)?;
        tracks.push(LibraryTrack {
            path,
            title,
            artist,
            album,
            album_artist,
            track_no,
            disc_no,
            duration_ms,
            bitrate,
            sample_rate,
            channels,
            codec,
            cover_path,
            size,
            media_path,
            reference_state,
            reference_keeper,
            reference_invalid_code,
        });
    }
    Ok(LibrarySnapshot {
        strings: strings.into_strings(),
        tracks,
    })
}

impl Db {
    pub fn upsert_track(&self, track: &Track) -> Result<i64> {
        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        let revision = allocate_revision(&transaction)?;
        let id = upsert_row(&transaction, track, revision)?;
        transaction.execute(
            "DELETE FROM library_deletions WHERE path = ?1",
            [track.path.as_str()],
        )?;
        crate::db::vocal::allocate_album_revision(&transaction)?;
        transaction.commit()?;
        Ok(id)
    }

    /// Writes several tracks in one transaction and returns the tracks that
    /// failed with their error. A scan pays one commit per batch instead of one
    /// per file, while the scanner keeps its per-file error reporting.
    pub fn upsert_tracks(&self, tracks: &[Track]) -> Result<Vec<(usize, Error)>> {
        if tracks.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        let revision = allocate_revision(&transaction)?;
        let mut failures = Vec::new();
        let mut changed = false;
        for (index, track) in tracks.iter().enumerate() {
            if let Err(error) = upsert_row(&transaction, track, revision) {
                failures.push((index, error));
            } else {
                changed = true;
                transaction.execute(
                    "DELETE FROM library_deletions WHERE path = ?1",
                    [track.path.as_str()],
                )?;
            }
        }
        if !changed {
            // Every statement failed: dropping the transaction rolls the
            // allocated revision back so no client sees an empty version.
            drop(transaction);
            return Ok(failures);
        }
        crate::db::vocal::allocate_album_revision(&transaction)?;
        transaction.commit()?;
        Ok(failures)
    }

    /// Reads the compact snapshot rows together with the library revision
    /// under one connection lock, so the returned pair is a consistent
    /// version even while another thread commits.
    pub fn library_snapshot_with_revision(&self) -> Result<(u64, LibrarySnapshot)> {
        let conn = self.lock()?;
        let revision = crate::db::read_library_revision(&conn)?;
        let mut stmt = conn.prepare(LIBRARY_SNAPSHOT_SQL)?;
        let mut rows = stmt.query([])?;
        let snapshot = read_snapshot_rows(&mut rows)?;
        Ok((revision, snapshot))
    }

    /// Reads the compact snapshot rows directly from SQLite. The string table
    /// is built during row iteration, avoiding a temporary `Vec<Track>`.
    pub fn library_snapshot(&self) -> Result<LibrarySnapshot> {
        self.library_snapshot_with_revision()
            .map(|(_, snapshot)| snapshot)
    }

    /// Reads the rows changed after `since` and the deletion tombstones under
    /// one connection lock, so the returned data and revision are consistent.
    pub(crate) fn library_sync(&self, since: u64) -> Result<LibrarySyncData> {
        let conn = self.lock()?;
        let revision = crate::db::read_library_revision(&conn)?;

        if since == 0 || since > revision {
            let mut stmt = conn.prepare(LIBRARY_SNAPSHOT_SQL)?;
            let mut rows = stmt.query([])?;
            let snapshot = read_snapshot_rows(&mut rows)?;
            return Ok(LibrarySyncData {
                revision,
                full: true,
                snapshot,
                removed: Vec::new(),
            });
        }
        if since == revision {
            return Ok(LibrarySyncData {
                revision,
                full: false,
                snapshot: LibrarySnapshot::default(),
                removed: Vec::new(),
            });
        }

        let since_sql = i64::try_from(since)
            .map_err(|_| Error::Other("library revision out of range".into()))?;
        let mut stmt = conn.prepare(DELTA_LIBRARY_SNAPSHOT_SQL)?;
        let mut rows = stmt.query([since_sql])?;
        let snapshot = read_snapshot_rows(&mut rows)?;
        let mut deletions = conn.prepare(
            "SELECT path FROM library_deletions WHERE revision > ?1 ORDER BY revision, path",
        )?;
        let removed = deletions
            .query_map([since_sql], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(LibrarySyncData {
            revision,
            full: false,
            snapshot,
            removed,
        })
    }

    pub fn list_tracks(&self) -> Result<Vec<Track>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(LIST_TRACKS_SQL)?;
        let rows = stmt.query_map([], row_to_track)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row?);
        }
        super::references::attach_track_references_on(&conn, &mut tracks)?;
        Ok(tracks)
    }

    pub fn search(&self, query: &str) -> Result<Vec<Track>> {
        let pattern = format!("%{}%", query.trim());
        let conn = self.lock()?;
        let mut stmt = conn.prepare(SEARCH_TRACKS_SQL)?;
        let rows = stmt.query_map([&pattern], row_to_track)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row?);
        }
        super::references::attach_track_references_on(&conn, &mut tracks)?;
        Ok(tracks)
    }

    pub fn get_track(&self, id: i64) -> Result<Option<Track>> {
        let conn = self.lock()?;
        let mut track = conn
            .query_row(GET_TRACK_SQL, [id], row_to_track)
            .optional()?;
        if let Some(track) = track.as_mut() {
            super::references::attach_track_references_on(&conn, std::slice::from_mut(track))?;
        }
        Ok(track)
    }

    pub fn get_track_by_path(&self, path: &str) -> Result<Option<Track>> {
        let conn = self.lock()?;
        let mut track = track_by_path_on(&conn, path)?;
        if let Some(track) = track.as_mut() {
            super::references::attach_track_references_on(&conn, std::slice::from_mut(track))?;
        }
        Ok(track)
    }

    /// Looks up several stored paths under one connection and one prepared
    /// statement. Queue resolution uses it to avoid a lock + prepare per track.
    pub fn tracks_by_paths(&self, paths: &[String]) -> Result<HashMap<String, Track>> {
        let mut found = HashMap::with_capacity(paths.len());
        if paths.is_empty() {
            return Ok(found);
        }
        let conn = self.lock()?;
        let mut statement = conn.prepare(TRACK_BY_PATH_SQL)?;
        for path in paths {
            if let Some(track) = statement
                .query_row([path.as_str()], row_to_track)
                .optional()?
            {
                found.insert(path.clone(), track);
            }
        }
        if !found.is_empty() {
            let mut tracks: Vec<Track> = found.drain().map(|(_, track)| track).collect();
            super::references::attach_track_references_on(&conn, &mut tracks)?;
            for track in tracks {
                found.insert(track.path.clone(), track);
            }
        }
        Ok(found)
    }

    pub fn set_loudness(&self, path: &str, lufs: f32, peak: f32) -> Result<()> {
        let conn = self.lock()?;
        // A CUE virtual track stores the analysis of its whole media file, so
        // one measurement updates every span that shares it.
        conn.execute(
            "UPDATE tracks SET lufs = ?1, lufs_peak = ?2 WHERE path = ?3 OR media_path = ?3",
            params![lufs, peak, path],
        )?;
        Ok(())
    }

    pub fn set_album_loudness(&self, ids: &[i64], lufs: f32, peak: f32) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }

        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        {
            let mut statement = transaction
                .prepare("UPDATE tracks SET album_lufs = ?1, album_lufs_peak = ?2 WHERE id = ?3")?;
            for id in ids {
                statement.execute(params![lufs, peak, id])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn remove_track_by_path(&self, path: &str) -> Result<bool> {
        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        Db::delete_vocal_for_paths(&transaction, &[path])?;
        let removed = transaction.execute("DELETE FROM tracks WHERE path = ?1", [path])?;
        if removed == 0 {
            return Ok(false);
        }
        let revision = allocate_revision(&transaction)?;
        transaction.execute(
            "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
            params![path, revision as i64],
        )?;
        crate::db::vocal::allocate_album_revision(&transaction)?;
        transaction.commit()?;
        Ok(true)
    }

    /// Deletes a batch of rows in one transaction; returns how many existed.
    pub fn remove_tracks_by_paths(&self, paths: &[String]) -> Result<u64> {
        if paths.is_empty() {
            return Ok(0);
        }

        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        let all_paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        Db::delete_vocal_for_paths(&transaction, &all_paths)?;
        let mut removed_paths: Vec<&str> = Vec::new();
        {
            let mut statement = transaction.prepare("DELETE FROM tracks WHERE path = ?1")?;
            for path in paths {
                if statement.execute([path])? > 0 {
                    removed_paths.push(path.as_str());
                }
            }
        }
        if removed_paths.is_empty() {
            return Ok(0);
        }
        let revision = allocate_revision(&transaction)?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
            )?;
            for path in &removed_paths {
                statement.execute(params![path, revision as i64])?;
            }
        }
        crate::db::vocal::allocate_album_revision(&transaction)?;
        transaction.commit()?;
        Ok(removed_paths.len() as u64)
    }

    /// Every CUE span of `media`, in disc order.
    pub fn spans_for_media(&self, media: &str) -> Result<Vec<Track>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(SPANS_FOR_MEDIA_SQL)?;
        let rows = stmt.query_map([media], row_to_track)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row?);
        }
        super::references::attach_track_references_on(&conn, &mut tracks)?;
        Ok(tracks)
    }

    /// CUE spans for several media paths, keyed by media path. Media without
    /// spans are omitted, so an ordinary track queue pays one connection and
    /// one prepared statement instead of one per track.
    pub fn spans_for_media_many(
        &self,
        media_paths: &[String],
    ) -> Result<HashMap<String, Vec<Track>>> {
        let mut spans = HashMap::new();
        if media_paths.is_empty() {
            return Ok(spans);
        }
        let conn = self.lock()?;
        let mut statement = conn.prepare(SPANS_FOR_MEDIA_SQL)?;
        let mut seen = HashSet::with_capacity(media_paths.len());
        for media in media_paths {
            if !seen.insert(media.as_str()) {
                continue;
            }
            let rows = statement.query_map([media.as_str()], row_to_track)?;
            let mut tracks = Vec::new();
            for row in rows {
                tracks.push(row?);
            }
            if !tracks.is_empty() {
                spans.insert(media.clone(), tracks);
            }
        }
        Ok(spans)
    }

    /// Every indexed row under `root`, as `(path, media_path)`. A CUE virtual
    /// track reports the whole-file path in the second slot so the scanner can
    /// decide whether it still exists and is still covered by a cue sheet.
    pub fn paths_under_root(&self, root: &Path) -> Result<Vec<(String, Option<String>)>> {
        let conn = self.lock()?;
        let root_text = root.to_string_lossy();
        // Drop trailing separators so the lower bound also includes a stored
        // path equal to the root itself; the ordinary root directory has no
        // non-separator prefix and keeps the full-scan fallback.
        let trimmed = root_text.trim_end_matches(std::path::is_separator);

        if trimmed.is_empty() {
            let mut stmt = conn.prepare("SELECT path, media_path FROM tracks")?;
            let rows = stmt.query_map([], path_and_media)?;
            return filter_paths_under_root(rows, root);
        }

        let Some(upper) = prefix_upper_bound(trimmed) else {
            let mut stmt = conn.prepare("SELECT path, media_path FROM tracks")?;
            let rows = stmt.query_map([], path_and_media)?;
            return filter_paths_under_root(rows, root);
        };

        // The range uses the path index to avoid loading the whole table per
        // root; the Rust component check still decides the exact matches so
        // `/music` never swallows `/music2` and trailing separators/backslashes
        // behave like `Path::starts_with`.
        let mut stmt =
            conn.prepare("SELECT path, media_path FROM tracks WHERE path >= ?1 AND path < ?2")?;
        let rows = stmt.query_map(params![trimmed, upper], path_and_media)?;
        filter_paths_under_root(rows, root)
    }

    pub fn count(&self) -> Result<i64> {
        let conn = self.lock()?;
        let count = conn.query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))?;
        Ok(count)
    }
}

/// Applies one complete reference projection from a scan in a single
/// transaction: removes stale tracker rows/tracks, upserts virtual rows and
/// `track_refs`, and bumps the library revision once so snapshots/deltas pick
/// up reference state changes.
pub(crate) struct ReferenceProjection {
    pub tracks: Vec<Track>,
    pub references: Vec<super::TrackReferenceRow>,
    pub stale_reference_ids: Vec<String>,
    pub stale_track_paths: Vec<String>,
}

impl Db {
    pub(crate) fn project_track_references(&self, projection: &ReferenceProjection) -> Result<u64> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;

        for id in &projection.stale_reference_ids {
            super::references::delete_track_reference_on(&tx, id)?;
        }
        for path in &projection.stale_track_paths {
            let removed = tx.execute("DELETE FROM tracks WHERE path = ?1", [path.as_str()])?;
            if removed > 0 {
                tx.execute(
                    "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
                     ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
                    params![path.as_str(), revision as i64],
                )?;
            }
        }
        for track in &projection.tracks {
            super::tracks::upsert_row(&tx, track, revision)?;
            tx.execute(
                "DELETE FROM library_deletions WHERE path = ?1",
                [track.path.as_str()],
            )?;
        }
        for reference in &projection.references {
            super::references::upsert_track_reference_on(&tx, reference)?;
            tx.execute(
                "UPDATE tracks SET library_rev = ?1 WHERE path = ?2",
                params![revision as i64, reference.virtual_path.as_str()],
            )?;
        }
        super::vocal::allocate_album_revision(&tx)?;
        tx.commit()?;
        Ok(revision)
    }
}

fn path_and_media(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Option<String>)> {
    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
}

fn filter_paths_under_root(
    rows: impl Iterator<Item = rusqlite::Result<(String, Option<String>)>>,
    root: &Path,
) -> Result<Vec<(String, Option<String>)>> {
    let mut paths = Vec::new();
    for row in rows {
        let (path, media) = row?;
        // Compared by component, not by string prefix: a Windows root keeps
        // its backslashes (the `{root}/` form matched nothing there), and
        // `/music` still does not swallow `/music2`.
        if Path::new(&path).starts_with(root) {
            paths.push((path, media));
        }
    }
    Ok(paths)
}

/// Smallest string strictly larger than every string starting with `prefix`.
fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        if let Some(next) = char::from_u32(last as u32 + 1) {
            let mut upper: String = chars.into_iter().collect();
            upper.push(next);
            return Some(upper);
        }
    }
    None
}

/// Track lookup on a connection or transaction the caller already holds.
pub(super) fn track_by_path_on(conn: &Connection, path: &str) -> Result<Option<Track>> {
    let track = conn
        .query_row(TRACK_BY_PATH_SQL, [path], row_to_track)
        .optional()?;
    Ok(track)
}
