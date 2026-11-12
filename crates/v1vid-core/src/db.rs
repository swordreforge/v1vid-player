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
        Ok(db)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| Error::Other("database lock poisoned".into()))
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.lock()?;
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
}

fn row_to_track(row: &Row<'_>) -> rusqlite::Result<Track> {
    Ok(Track {
        id: row.get(0)?,
        path: row.get(1)?,
        title: row.get(2)?,
        artist: row.get(3)?,
        album: row.get(4)?,
        album_artist: row.get(5)?,
        track_no: row.get::<_, Option<i64>>(6)?.map(|value| value as u32),
        disc_no: row.get::<_, Option<i64>>(7)?.map(|value| value as u32),
        year: row.get::<_, Option<i64>>(8)?.map(|value| value as i32),
        genre: row.get(9)?,
        duration_ms: row.get::<_, i64>(10)?.max(0) as u64,
        bitrate: row.get::<_, Option<i64>>(11)?.map(|value| value as u32),
        sample_rate: row.get::<_, Option<i64>>(12)?.map(|value| value as u32),
        channels: row.get::<_, Option<i64>>(13)?.map(|value| value as u32),
        codec: row.get(14)?,
        cover_path: row.get(15)?,
        size: row.get::<_, i64>(16)?.max(0) as u64,
        mtime: row.get(17)?,
        replaygain_track_gain: row.get::<_, Option<f64>>(18)?.map(|value| value as f32),
        replaygain_track_peak: row.get::<_, Option<f64>>(19)?.map(|value| value as f32),
        replaygain_album_gain: row.get::<_, Option<f64>>(20)?.map(|value| value as f32),
        replaygain_album_peak: row.get::<_, Option<f64>>(21)?.map(|value| value as f32),
        lufs: row.get::<_, Option<f64>>(22)?.map(|value| value as f32),
        lufs_peak: row.get::<_, Option<f64>>(23)?.map(|value| value as f32),
        album_lufs: row.get::<_, Option<f64>>(24)?.map(|value| value as f32),
        album_lufs_peak: row.get::<_, Option<f64>>(25)?.map(|value| value as f32),
    })
}
