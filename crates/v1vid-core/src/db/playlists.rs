//! Playlists and their items.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::error::Result;
use crate::model::Track;
use crate::variant::{SongKey, quality_rank};

use crate::db::tracks::track_by_path_on;
use crate::db::{Db, row_to_track_at};

/// Drops duplicate quality variants from playlists written by older builds.
/// The first slot of each logical song stays; the best-quality file keeps it.
pub(super) fn dedupe_playlist_variants(conn: &Connection) -> Result<()> {
    let playlist_ids: Vec<i64> = {
        let mut stmt = conn.prepare("SELECT id FROM playlists")?;
        stmt.query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let tx = conn.unchecked_transaction()?;
    for playlist_id in playlist_ids {
        let rows: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT rowid, path FROM playlist_items
                 WHERE playlist_id = ?1 ORDER BY position, rowid",
            )?;
            stmt.query_map([playlist_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };

        let mut kept: Vec<(i64, String)> = Vec::new();
        let mut slots: HashMap<SongKey, usize> = HashMap::new();
        let mut delete_rowids: Vec<i64> = Vec::new();

        for (rowid, path) in rows {
            let Some(track) = track_by_path_on(&tx, &path)? else {
                kept.push((rowid, path));
                continue;
            };
            let key = SongKey::from_track(&track);
            if let Some(&slot) = slots.get(&key) {
                let current_path = kept[slot].1.clone();
                let current_rank =
                    track_by_path_on(&tx, &current_path)?.map(|current| quality_rank(&current));
                if current_rank.is_none_or(|current| quality_rank(&track) > current) {
                    tx.execute(
                        "UPDATE playlist_items SET path = ?1 WHERE rowid = ?2",
                        params![path, kept[slot].0],
                    )?;
                    delete_rowids.push(rowid);
                    kept[slot].1 = path;
                } else {
                    delete_rowids.push(rowid);
                }
                continue;
            }
            slots.insert(key, kept.len());
            kept.push((rowid, path));
        }

        for rowid in delete_rowids {
            tx.execute("DELETE FROM playlist_items WHERE rowid = ?1", [rowid])?;
        }
        for (position, (rowid, _)) in kept.iter().enumerate() {
            tx.execute(
                "UPDATE playlist_items SET position = ?1 WHERE rowid = ?2",
                params![position as i64, rowid],
            )?;
        }
    }

    tx.commit()?;
    Ok(())
}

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

    /// Appends a track to the end of a playlist.
    ///
    /// A song appears at most once per playlist: the same path is ignored, and
    /// another quality variant of the same logical song replaces the existing
    /// path in place, keeping the playlist's order.
    pub fn append_playlist_item(&self, id: i64, path: &str) -> Result<bool> {
        let conn = self.lock()?;
        let duplicate = conn.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM playlist_items WHERE playlist_id = ?1 AND path = ?2
             )",
            params![id, path],
            |row| row.get::<_, bool>(0),
        )?;
        if duplicate {
            return Ok(false);
        }

        if let Some(new_track) = track_by_path_on(&conn, path)? {
            let new_key = SongKey::from_track(&new_track);
            let existing: Vec<(i64, String)> = {
                let mut stmt = conn.prepare(
                    "SELECT position, path FROM playlist_items
                     WHERE playlist_id = ?1 ORDER BY position",
                )?;
                let rows = stmt.query_map([id], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };

            for (position, existing_path) in existing {
                let Some(track) = track_by_path_on(&conn, &existing_path)? else {
                    continue;
                };
                if SongKey::from_track(&track) == new_key {
                    conn.execute(
                        "UPDATE playlist_items SET path = ?3
                         WHERE playlist_id = ?1 AND position = ?2",
                        params![id, position, path],
                    )?;
                    return Ok(true);
                }
            }
        }

        let inserted = conn.execute(
            "INSERT INTO playlist_items (playlist_id, position, path)
             SELECT ?1, COALESCE(MAX(position) + 1, 0), ?2
             FROM playlist_items WHERE playlist_id = ?1",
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

        // Positions are assigned as the list is written: a duplicate path
        // collapses into its first occurrence, while another quality variant
        // replaces the previous variant in place.
        let mut seen = HashSet::new();
        let mut song_slots = HashMap::new();
        let mut output: Vec<String> = Vec::new();

        for path in paths {
            if !seen.insert(path.as_str()) {
                continue;
            }

            let key = track_by_path_on(&tx, path)?.map(|track| SongKey::from_track(&track));
            if let Some(key) = key {
                if let Some(&slot) = song_slots.get(&key) {
                    let previous = std::mem::replace(&mut output[slot], path.clone());
                    seen.remove(previous.as_str());
                    continue;
                }
                song_slots.insert(key, output.len());
            }

            output.push(path.clone());
        }

        for (position, path) in output.iter().enumerate() {
            tx.execute(
                "INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, ?2, ?3)",
                params![id, position as i64, path],
            )?;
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

        // Older rows could hold both a FLAC and an MP3 of the same song. Read
        // them as one entry, keeping the first position and the better file.
        let mut result = Vec::new();
        let mut slots: HashMap<SongKey, usize> = HashMap::new();
        for (path, track) in items {
            let Some(track) = track else {
                result.push((path, None));
                continue;
            };
            let key = SongKey::from_track(&track);
            if let Some(&slot) = slots.get(&key) {
                let current = result[slot]
                    .1
                    .as_ref()
                    .expect("a song slot always holds a track");
                if quality_rank(&track) > quality_rank(current) {
                    result[slot] = (path, Some(track));
                }
                continue;
            }
            slots.insert(key, result.len());
            result.push((path, Some(track)));
        }

        Ok(result)
    }
}
