//! Playlists and their items.

use rusqlite::params;

use crate::error::Result;
use crate::model::Track;

use super::{Db, row_to_track_at};

impl Db {
    pub(super) fn seed_default_playlist(&self) -> Result<()> {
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
                    t.lufs, t.lufs_peak, t.album_lufs, t.album_lufs_peak,
                    t.media_path, t.cue_start_ms, t.cue_end_ms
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
