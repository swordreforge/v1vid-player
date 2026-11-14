use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::{Error, Result};
use crate::model::Track;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS tracks (
    id           INTEGER PRIMARY KEY,
    path         TEXT NOT NULL UNIQUE,
    title        TEXT NOT NULL DEFAULT '',
    artist       TEXT NOT NULL DEFAULT '',
    album        TEXT NOT NULL DEFAULT '',
    album_artist TEXT,
    track_no     INTEGER,
    disc_no      INTEGER,
    year         INTEGER,
    genre        TEXT,
    duration_ms  INTEGER NOT NULL DEFAULT 0,
    bitrate      INTEGER,
    sample_rate  INTEGER,
    channels     INTEGER,
    codec        TEXT,
    cover_path   TEXT,
    size         INTEGER NOT NULL DEFAULT 0,
    mtime        INTEGER NOT NULL DEFAULT 0,
    rg_track_gain REAL,
    rg_track_peak REAL,
    rg_album_gain REAL,
    rg_album_peak REAL,
    lufs         REAL,
    lufs_peak    REAL,
    album_lufs   REAL,
    album_lufs_peak REAL,
    added_at     INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);
CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album);
CREATE INDEX IF NOT EXISTS idx_tracks_path ON tracks(path);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS playlists (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE IF NOT EXISTS playlist_items (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    path        TEXT NOT NULL,
    PRIMARY KEY (playlist_id, position)
);
"#;

const TRACK_COLS: &str = "id, path, title, artist, album, album_artist, track_no, disc_no, year, genre, duration_ms, bitrate, sample_rate, channels, codec, cover_path, size, mtime, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, lufs, lufs_peak, album_lufs, album_lufs_peak";

const UPSERT: &str = r#"
INSERT INTO tracks (
    path, title, artist, album, album_artist, track_no, disc_no, year, genre,
    duration_ms, bitrate, sample_rate, channels, codec, cover_path, size, mtime,
    rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak
) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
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
    rg_album_peak = excluded.rg_album_peak
RETURNING id
"#;

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.migrate()?;
        db.seed_default_playlist()?;
        Ok(db)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| Error::Other("database lock poisoned".into()))
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.lock()?;

        // An earlier build created playlist_items with track_path/sort_order and
        // no path/position columns. Nothing reads that layout, so rebuild it.
        let has_legacy_items = {
            let mut stmt = conn.prepare("PRAGMA table_info(playlist_items)")?;
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .flatten()
                .any(|name| name == "track_path")
        };
        if has_legacy_items {
            conn.execute("DROP TABLE playlist_items", [])?;
        }

        conn.execute_batch(SCHEMA)?;

        let has_cover_path = {
            let mut stmt = conn.prepare("PRAGMA table_info(tracks)")?;
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .flatten()
                .any(|name| name == "cover_path")
        };

        if !has_cover_path {
            conn.execute("ALTER TABLE tracks ADD COLUMN cover_path TEXT", [])?;
        }

        // Older builds let the same song be added twice. Keep the first
        // occurrence and close the gaps left in `position` afterwards, so the
        // stored order still reads as a gapless sequence.
        let duplicates = conn.execute(
            "DELETE FROM playlist_items
             WHERE rowid NOT IN (
                 SELECT MIN(rowid) FROM playlist_items GROUP BY playlist_id, path
             )",
            [],
        )?;
        if duplicates > 0 {
            conn.execute(
                "UPDATE playlist_items
                 SET position = (
                     SELECT COUNT(*) FROM playlist_items AS other
                     WHERE other.playlist_id = playlist_items.playlist_id
                       AND other.position < playlist_items.position
                 )",
                [],
            )?;
        }

        for column in [
            "rg_track_gain",
            "rg_track_peak",
            "rg_album_gain",
            "rg_album_peak",
            "lufs",
            "lufs_peak",
            "album_lufs",
            "album_lufs_peak",
        ] {
            let exists = {
                let mut stmt = conn.prepare("PRAGMA table_info(tracks)")?;
                stmt.query_map([], |row| row.get::<_, String>(1))?
                    .flatten()
                    .any(|name| name == column)
            };

            if !exists {
                conn.execute(&format!("ALTER TABLE tracks ADD COLUMN {column} REAL"), [])?;
            }
        }

        Ok(())
    }

    pub fn upsert_track(&self, track: &Track) -> Result<i64> {
        let conn = self.lock()?;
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
            ],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    pub fn list_tracks(&self) -> Result<Vec<Track>> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {TRACK_COLS} FROM tracks ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_no, track_no, title"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_track)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row?);
        }
        Ok(tracks)
    }

    pub fn search(&self, query: &str) -> Result<Vec<Track>> {
        let pattern = format!("%{}%", query.trim());
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {TRACK_COLS} FROM tracks WHERE title LIKE ?1 OR artist LIKE ?1 OR album LIKE ?1 ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_no, track_no, title"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([&pattern], row_to_track)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row?);
        }
        Ok(tracks)
    }

    pub fn get_track(&self, id: i64) -> Result<Option<Track>> {
        let conn = self.lock()?;
        let sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE id = ?1");
        let track = conn.query_row(&sql, [id], row_to_track).optional()?;
        Ok(track)
    }

    pub fn get_track_by_path(&self, path: &str) -> Result<Option<Track>> {
        let conn = self.lock()?;
        let sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE path = ?1");
        let track = conn.query_row(&sql, [path], row_to_track).optional()?;
        Ok(track)
    }

    pub fn set_loudness(&self, path: &str, lufs: f32, peak: f32) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE tracks SET lufs = ?1, lufs_peak = ?2 WHERE path = ?3",
            params![lufs, peak, path],
        )?;
        Ok(())
    }

    pub fn set_album_loudness(&self, ids: &[i64], lufs: f32, peak: f32) -> Result<()> {
        let conn = self.lock()?;
        for id in ids {
            conn.execute(
                "UPDATE tracks SET album_lufs = ?1, album_lufs_peak = ?2 WHERE id = ?3",
                params![lufs, peak, id],
            )?;
        }
        Ok(())
    }

    pub fn remove_track_by_path(&self, path: &str) -> Result<bool> {
        let conn = self.lock()?;
        let removed = conn.execute("DELETE FROM tracks WHERE path = ?1", [path])?;
        Ok(removed > 0)
    }

    pub fn paths_under_root(&self, root: &Path) -> Result<Vec<String>> {
        let conn = self.lock()?;
        let prefix = format!("{}/", root.to_string_lossy().trim_end_matches('/'));
        let mut stmt = conn.prepare("SELECT path FROM tracks")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;

        let mut paths = Vec::new();
        for row in rows {
            let path = row?;
            if path.starts_with(&prefix) {
                paths.push(path);
            }
        }
        Ok(paths)
    }

    pub fn count(&self) -> Result<i64> {
        let conn = self.lock()?;
        let count = conn.query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))?;
        Ok(count)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.lock()?;
        let value = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(value)
    }

    /// Creates the built-in "我的喜欢" list the first time the database is
    /// opened. A marker in `settings` keeps it from coming back after the user
    /// deletes it.
    fn seed_default_playlist(&self) -> Result<()> {
        const MARKER: &str = "playlists.seeded_favorites";
        if self.get_setting(MARKER)?.is_some() {
            return Ok(());
        }
        self.create_playlist("我的喜欢")?;
        self.set_setting(MARKER, "1")
    }

    pub fn create_playlist(&self, name: &str) -> Result<i64> {
        let conn = self.lock()?;
        conn.execute("INSERT INTO playlists (name) VALUES (?1)", [name])?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_playlists(&self) -> Result<Vec<(i64, String, usize)>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT p.id, p.name, COUNT(i.path)
             FROM playlists p
             LEFT JOIN playlist_items i ON i.playlist_id = p.id
             GROUP BY p.id
             ORDER BY p.created_at, p.id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as usize))
        })?;
        let mut playlists = Vec::new();
        for row in rows {
            playlists.push(row?);
        }
        Ok(playlists)
    }

    pub fn rename_playlist(&self, id: i64, name: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE playlists SET name = ?1 WHERE id = ?2",
            params![name, id],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_playlist(&self, id: i64) -> Result<bool> {
        let conn = self.lock()?;
        let removed = conn.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
        Ok(removed > 0)
    }

    /// Appends one path to the end of a playlist. The same path may appear
    /// more than once, since a song can belong in several positions.
    /// Appends a track, ignoring it when the playlist already holds that path.
    ///
    /// A song appears at most once per playlist, so the list stays a set with an
    /// order rather than accumulating duplicates.
    pub fn append_playlist_item(&self, id: i64, path: &str) -> Result<bool> {
        let conn = self.lock()?;
        let inserted = conn.execute(
            "INSERT INTO playlist_items (playlist_id, position, path)
             SELECT ?1, COALESCE(MAX(position) + 1, 0), ?2
             FROM playlist_items WHERE playlist_id = ?1
             HAVING NOT EXISTS (
                 SELECT 1 FROM playlist_items WHERE playlist_id = ?1 AND path = ?2
             )",
            params![id, path],
        )?;
        Ok(inserted > 0)
    }

    pub fn remove_playlist_item(&self, id: i64, path: &str) -> Result<bool> {
        let conn = self.lock()?;
        let removed = conn.execute(
            "DELETE FROM playlist_items WHERE playlist_id = ?1 AND path = ?2",
            params![id, path],
        )?;
        Ok(removed > 0)
    }

    /// Replaces every item of a playlist in one transaction, so a crash can
    /// never leave it half-written.
    pub fn set_playlist_items(&self, id: i64, paths: &[String]) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM playlist_items WHERE playlist_id = ?1", [id])?;

        // Positions are assigned as the list is written, so a duplicate path
        // collapses into its first occurrence instead of splitting the order.
        let mut seen = std::collections::HashSet::new();
        let mut position = 0i64;
        for path in paths {
            if !seen.insert(path.as_str()) {
                continue;
            }
            tx.execute(
                "INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, ?2, ?3)",
                params![id, position, path],
            )?;
            position += 1;
        }

        tx.commit()?;
        Ok(())
    }

    /// Returns each stored path with its track metadata when the file is still
    /// in the library. Missing entries keep their path so they can come back
    /// once the file is rescanned.
    pub fn playlist_items(&self, id: i64) -> Result<Vec<(String, Option<Track>)>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT i.path, t.id, t.path, t.title, t.artist, t.album, t.album_artist,
                    t.track_no, t.disc_no, t.year, t.genre, t.duration_ms, t.bitrate,
                    t.sample_rate, t.channels, t.codec, t.cover_path, t.size, t.mtime,
                    t.rg_track_gain, t.rg_track_peak, t.rg_album_gain, t.rg_album_peak,
                    t.lufs, t.lufs_peak, t.album_lufs, t.album_lufs_peak
             FROM playlist_items i
             LEFT JOIN tracks t ON t.path = i.path
             WHERE i.playlist_id = ?1
             ORDER BY i.position",
        )?;
        let rows = stmt.query_map([id], |row| {
            let path: String = row.get(0)?;
            let track = if row.get::<_, Option<i64>>(1)?.is_some() {
                Some(row_to_track_at(row, 1)?)
            } else {
                None
            };
            Ok((path, track))
        })?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }
}

fn row_to_track(row: &Row<'_>) -> rusqlite::Result<Track> {
    row_to_track_at(row, 0)
}

/// Reads a track whose columns start at `offset`, so queries that join other
/// columns in front of `TRACK_COLS` can reuse the same mapping.
fn row_to_track_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<Track> {
    Ok(Track {
        id: row.get(offset)?,
        path: row.get(offset + 1)?,
        title: row.get(offset + 2)?,
        artist: row.get(offset + 3)?,
        album: row.get(offset + 4)?,
        album_artist: row.get(offset + 5)?,
        track_no: row
            .get::<_, Option<i64>>(offset + 6)?
            .map(|value| value as u32),
        disc_no: row
            .get::<_, Option<i64>>(offset + 7)?
            .map(|value| value as u32),
        year: row
            .get::<_, Option<i64>>(offset + 8)?
            .map(|value| value as i32),
        genre: row.get(offset + 9)?,
        duration_ms: row.get::<_, i64>(offset + 10)?.max(0) as u64,
        bitrate: row
            .get::<_, Option<i64>>(offset + 11)?
            .map(|value| value as u32),
        sample_rate: row
            .get::<_, Option<i64>>(offset + 12)?
            .map(|value| value as u32),
        channels: row
            .get::<_, Option<i64>>(offset + 13)?
            .map(|value| value as u32),
        codec: row.get(offset + 14)?,
        cover_path: row.get(offset + 15)?,
        size: row.get::<_, i64>(offset + 16)?.max(0) as u64,
        mtime: row.get(offset + 17)?,
        replaygain_track_gain: row
            .get::<_, Option<f64>>(offset + 18)?
            .map(|value| value as f32),
        replaygain_track_peak: row
            .get::<_, Option<f64>>(offset + 19)?
            .map(|value| value as f32),
        replaygain_album_gain: row
            .get::<_, Option<f64>>(offset + 20)?
            .map(|value| value as f32),
        replaygain_album_peak: row
            .get::<_, Option<f64>>(offset + 21)?
            .map(|value| value as f32),
        lufs: row
            .get::<_, Option<f64>>(offset + 22)?
            .map(|value| value as f32),
        lufs_peak: row
            .get::<_, Option<f64>>(offset + 23)?
            .map(|value| value as f32),
        album_lufs: row
            .get::<_, Option<f64>>(offset + 24)?
            .map(|value| value as f32),
        album_lufs_peak: row
            .get::<_, Option<f64>>(offset + 25)?
            .map(|value| value as f32),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_temp(name: &str) -> (Db, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("v1vid-db-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        (Db::open(&path).unwrap(), path)
    }

    fn sample_track(path: &str) -> Track {
        Track {
            path: path.into(),
            title: format!("title of {path}"),
            ..Track::default()
        }
    }

    #[test]
    fn a_song_appears_once_per_playlist() {
        let (db, file) = open_temp("dedupe");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        let id = db.create_playlist("一次").unwrap();

        assert!(db.append_playlist_item(id, "/music/a.flac").unwrap());
        assert!(!db.append_playlist_item(id, "/music/a.flac").unwrap());
        assert_eq!(db.playlist_items(id).unwrap().len(), 1);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn set_items_collapses_duplicate_paths() {
        let (db, file) = open_temp("set-dedupe");
        let id = db.create_playlist("压缩").unwrap();

        db.set_playlist_items(
            id,
            &[
                "/music/a.flac".into(),
                "/music/b.flac".into(),
                "/music/a.flac".into(),
            ],
        )
        .unwrap();

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/a.flac", "/music/b.flac"]);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn removing_one_item_keeps_the_rest() {
        let (db, file) = open_temp("remove-one");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        db.upsert_track(&sample_track("/music/b.flac")).unwrap();
        let id = db.create_playlist("移除").unwrap();
        db.append_playlist_item(id, "/music/a.flac").unwrap();
        db.append_playlist_item(id, "/music/b.flac").unwrap();

        assert!(db.remove_playlist_item(id, "/music/a.flac").unwrap());
        assert!(!db.remove_playlist_item(id, "/music/a.flac").unwrap());

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/b.flac"]);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn playlist_items_keep_order_and_missing_entries() {
        let (db, file) = open_temp("order");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        db.upsert_track(&sample_track("/music/c.flac")).unwrap();

        let id = db.create_playlist("夜路").unwrap();
        db.set_playlist_items(
            id,
            &[
                "/music/c.flac".into(),
                "/music/missing.flac".into(),
                "/music/a.flac".into(),
            ],
        )
        .unwrap();

        let items = db.playlist_items(id).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            ["/music/c.flac", "/music/missing.flac", "/music/a.flac"]
        );
        assert!(items[0].1.is_some());
        assert!(items[1].1.is_none());
        assert_eq!(items[2].1.as_ref().unwrap().title, "title of /music/a.flac");

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn set_items_replaces_previous_contents() {
        let (db, file) = open_temp("replace");
        let id = db.create_playlist("旧").unwrap();
        db.set_playlist_items(id, &["/a".into(), "/b".into()])
            .unwrap();
        db.set_playlist_items(id, &["/c".into()]).unwrap();

        let items = db.playlist_items(id).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, "/c");

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn deleting_playlist_removes_its_items_only() {
        let (db, file) = open_temp("cascade");
        let keep = db.create_playlist("保留").unwrap();
        let drop = db.create_playlist("删除").unwrap();
        db.set_playlist_items(keep, &["/a".into()]).unwrap();
        db.set_playlist_items(drop, &["/b".into(), "/c".into()])
            .unwrap();

        assert!(db.delete_playlist(drop).unwrap());
        assert!(db.playlist_items(drop).unwrap().is_empty());
        assert_eq!(db.playlist_items(keep).unwrap().len(), 1);

        let kept: Vec<(String, usize)> = db
            .list_playlists()
            .unwrap()
            .into_iter()
            .filter(|(id, _, _)| *id == keep || *id == drop)
            .map(|(_, name, count)| (name, count))
            .collect();
        assert_eq!(kept, [("保留".to_string(), 1)]);

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn favorites_is_seeded_once_and_stays_deleted() {
        let (db, file) = open_temp("favorites");
        let names: Vec<String> = db
            .list_playlists()
            .unwrap()
            .into_iter()
            .map(|(_, name, _)| name)
            .collect();
        assert_eq!(names, ["我的喜欢"]);

        let id = db.list_playlists().unwrap()[0].0;
        db.delete_playlist(id).unwrap();
        drop(db);

        let reopened = Db::open(&file).unwrap();
        assert!(reopened.list_playlists().unwrap().is_empty());

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn legacy_playlist_items_table_is_rebuilt_on_open() {
        let path = std::env::temp_dir().join(format!("v1vid-db-legacy-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE playlists (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
                     created_at INTEGER NOT NULL DEFAULT (unixepoch()));
                 CREATE TABLE playlist_items (playlist_id INTEGER NOT NULL,
                     track_path TEXT NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0,
                     PRIMARY KEY (playlist_id, track_path));",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let id = db.create_playlist("新").unwrap();
        db.append_playlist_item(id, "/music/a.flac").unwrap();

        let lists = db.list_playlists().unwrap();
        assert!(
            lists
                .iter()
                .any(|(list_id, name, count)| { *list_id == id && name == "新" && *count == 1 })
        );

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn append_reports_whether_the_song_was_new() {
        let (db, file) = open_temp("append");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        db.upsert_track(&sample_track("/music/b.flac")).unwrap();
        let id = db.create_playlist("夜路").unwrap();

        assert!(db.append_playlist_item(id, "/music/a.flac").unwrap());
        assert!(db.append_playlist_item(id, "/music/b.flac").unwrap());
        // Re-adding an existing song is a no-op rather than a duplicate row.
        assert!(!db.append_playlist_item(id, "/music/a.flac").unwrap());

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/a.flac", "/music/b.flac"]);

        let _ = std::fs::remove_file(file);
    }
}
