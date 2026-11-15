//! Track rows.

use std::path::Path;

use rusqlite::{OptionalExtension, params};

use crate::error::Result;
use crate::model::Track;

use super::{Db, row_to_track};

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

impl Db {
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
}
