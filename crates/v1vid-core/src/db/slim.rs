//! Atomic database changes for library slimming with snapshots for rollback.
//!
//! Deletions write library tombstones + revision, snapshot `track_vocal` rows
//! before the foreign-key cascade, remap playlist items to the keeper and
//! journal playlist before/after rows so rollback can restore exact slots.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::error::{Error, Result};
use crate::model::Track;

/// Exact `track_vocal` row captured before deleting a track. Restored verbatim
/// (class/source/score/model/timestamps) without any stale/cleanup rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SlimVocalSnapshot {
    pub path: String,
    pub class: i64,
    pub score: Option<f64>,
    pub source: i64,
    pub model_id: Option<String>,
    pub analyzed_mtime: Option<i64>,
    pub analyzed_size: Option<i64>,
    pub revision: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SlimPlaylistItem {
    pub position: i64,
    pub path: String,
}

/// Full playlist contents before/after one slimming apply. Playlist edits made
/// externally after apply are detected on rollback and left untouched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SlimPlaylistChange {
    pub playlist_id: i64,
    pub before: Vec<SlimPlaylistItem>,
    pub after: Vec<SlimPlaylistItem>,
}

fn read_vocal(conn: &Connection, path: &str) -> Result<Option<SlimVocalSnapshot>> {
    conn.query_row(
        "SELECT path, class, score, source, model_id, analyzed_mtime, analyzed_size, revision, updated_at
         FROM track_vocal WHERE path = ?1",
        [path],
        |row| {
            Ok(SlimVocalSnapshot {
                path: row.get(0)?,
                class: row.get(1)?,
                score: row.get(2)?,
                source: row.get(3)?,
                model_id: row.get(4)?,
                analyzed_mtime: row.get(5)?,
                analyzed_size: row.get(6)?,
                revision: row.get(7)?,
                updated_at: row.get(8)?,
            })
        },
    )
    .optional()
    .map_err(Error::from)
}

fn insert_vocal(conn: &Connection, snapshot: &SlimVocalSnapshot) -> Result<()> {
    conn.execute(
        "INSERT INTO track_vocal (
             path, class, score, source, model_id, analyzed_mtime, analyzed_size, revision, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            snapshot.path,
            snapshot.class,
            snapshot.score,
            snapshot.source,
            snapshot.model_id,
            snapshot.analyzed_mtime,
            snapshot.analyzed_size,
            snapshot.revision,
            snapshot.updated_at,
        ],
    )?;
    Ok(())
}

fn read_playlist_rows(conn: &Connection, playlist_id: i64) -> Result<Vec<SlimPlaylistItem>> {
    let mut statement = conn.prepare(
        "SELECT position, path FROM playlist_items WHERE playlist_id = ?1 ORDER BY position",
    )?;
    let rows = statement.query_map([playlist_id], |row| {
        Ok(SlimPlaylistItem {
            position: row.get(0)?,
            path: row.get(1)?,
        })
    })?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row?);
    }
    Ok(items)
}

fn write_playlist_rows(
    conn: &Connection,
    playlist_id: i64,
    items: &[SlimPlaylistItem],
) -> Result<()> {
    conn.execute(
        "DELETE FROM playlist_items WHERE playlist_id = ?1",
        [playlist_id],
    )?;
    let mut statement = conn
        .prepare("INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, ?2, ?3)")?;
    for item in items {
        statement.execute(params![playlist_id, item.position, item.path])?;
    }
    Ok(())
}

fn track_matches_snapshot(current: &Track, snapshot: &Track) -> bool {
    let mut left = current.clone();
    let mut right = snapshot.clone();
    left.id = 0;
    right.id = 0;
    serde_json::to_value(&left).ok() == serde_json::to_value(&right).ok()
}

impl Db {
    pub(crate) fn slim_vocal_snapshot(&self, path: &str) -> Result<Option<SlimVocalSnapshot>> {
        let conn = self.lock()?;
        read_vocal(&conn, path)
    }

    pub(crate) fn slim_playlist_impact(&self, paths: &[String]) -> Result<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        let conn = self.lock()?;
        let mut statement = conn.prepare("SELECT COUNT(*) FROM playlist_items WHERE path = ?1")?;
        let mut total = 0usize;
        for path in paths {
            let count: i64 = statement.query_row([path.as_str()], |row| row.get(0))?;
            total = total.saturating_add(count.max(0) as usize);
        }
        Ok(total)
    }

    /// Captures every playlist containing a removed path, remaps removed
    /// paths to their keeper and collapses resulting duplicates while keeping
    /// the first slot. Playlists without a removed path are untouched.
    pub(crate) fn slim_playlist_changes(
        &self,
        mapping: &HashMap<String, String>,
    ) -> Result<Vec<SlimPlaylistChange>> {
        if mapping.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock()?;
        let mut playlist_ids = HashSet::new();
        {
            let mut statement =
                conn.prepare("SELECT DISTINCT playlist_id FROM playlist_items WHERE path = ?1")?;
            for path in mapping.keys() {
                let rows = statement.query_map([path.as_str()], |row| row.get::<_, i64>(0))?;
                for row in rows {
                    playlist_ids.insert(row?);
                }
            }
        }
        let mut sorted_ids: Vec<i64> = playlist_ids.into_iter().collect();
        sorted_ids.sort_unstable();
        let mut changes = Vec::new();
        for playlist_id in sorted_ids {
            let before = read_playlist_rows(&conn, playlist_id)?;
            let mut seen = HashSet::new();
            let mut after = Vec::new();
            for item in &before {
                let mapped = mapping
                    .get(&item.path)
                    .cloned()
                    .unwrap_or_else(|| item.path.clone());
                if seen.insert(mapped.clone()) {
                    after.push(SlimPlaylistItem {
                        position: after.len() as i64,
                        path: mapped,
                    });
                }
            }
            if after != before {
                changes.push(SlimPlaylistChange {
                    playlist_id,
                    before,
                    after,
                });
            }
        }
        Ok(changes)
    }

    /// Removes tracks, updates playlists, writes tombstones and bumps revisions
    /// in one transaction. At least one keeper per logical group is guaranteed
    /// by the planner; this method verifies rows/playlists are still in the
    /// expected state before mutating anything.
    pub(crate) fn slim_apply_db(
        &self,
        remove_paths: &[String],
        playlist_changes: &[SlimPlaylistChange],
    ) -> Result<u64> {
        if remove_paths.is_empty() {
            return Err(Error::Other("没有要移出的曲目".into()));
        }
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;

        for change in playlist_changes {
            let current = read_playlist_rows(&tx, change.playlist_id)?;
            if current != change.before {
                return Err(Error::Other(format!(
                    "歌单 {} 在计划后发生变化，请重新生成计划",
                    change.playlist_id
                )));
            }
        }
        for path in remove_paths {
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT id FROM tracks WHERE path = ?1",
                    [path.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(Error::Other(format!(
                    "曲目已不在曲库中，请重新运行分析：{path}"
                )));
            }
        }

        for change in playlist_changes {
            write_playlist_rows(&tx, change.playlist_id, &change.after)?;
        }

        let path_refs: Vec<&str> = remove_paths.iter().map(String::as_str).collect();
        Db::delete_vocal_for_paths(&tx, &path_refs)?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;
        {
            let mut delete_track = tx.prepare("DELETE FROM tracks WHERE path = ?1")?;
            let mut tombstone = tx.prepare(
                "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
            )?;
            for path in remove_paths {
                if delete_track.execute([path.as_str()])? != 1 {
                    return Err(Error::Other(format!(
                        "删除曲目失败：路径不存在或重复：{path}"
                    )));
                }
                tombstone.execute(params![path, revision as i64])?;
            }
        }
        super::vocal::allocate_album_revision(&tx)?;
        tx.commit()?;
        Ok(revision)
    }

    /// Restores track rows, their journaled `track_vocal` snapshots, clears
    /// tombstones and restores playlist slots. If a track/playlist was changed
    /// externally after apply, conflicting playlist changes are skipped with a
    /// warning rather than overwritten; a conflicting track row is an error.
    pub(crate) fn slim_restore_db(
        &self,
        tracks: &[(Track, Option<SlimVocalSnapshot>)],
        playlist_changes: &[SlimPlaylistChange],
    ) -> Result<(u64, Vec<String>)> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;
        let mut warnings = Vec::new();
        let mut restored_any = false;
        let mut vocal_changed = false;

        for (track, vocal) in tracks {
            match super::tracks::track_by_path_on(&tx, &track.path)? {
                Some(existing) if track_matches_snapshot(&existing, track) => {}
                Some(_) => {
                    return Err(Error::Other(format!(
                        "回滚冲突：曲目路径已存在且内容不同：{}",
                        track.path
                    )));
                }
                None => {
                    super::tracks::upsert_row(&tx, track, revision)?;
                    restored_any = true;
                }
            }
            if let Some(snapshot) = vocal {
                match read_vocal(&tx, &snapshot.path)? {
                    Some(existing) if existing == *snapshot => {}
                    Some(_) => {
                        return Err(Error::Other(format!(
                            "回滚冲突：曲目分类判决已被修改：{}",
                            snapshot.path
                        )));
                    }
                    None => {
                        insert_vocal(&tx, snapshot)?;
                        vocal_changed = true;
                        restored_any = true;
                    }
                }
            }
            tx.execute(
                "DELETE FROM library_deletions WHERE path = ?1",
                [track.path.as_str()],
            )?;
        }
        if vocal_changed {
            tx.execute(
                "UPDATE vocal_state SET revision = revision + 1 WHERE id = 1",
                [],
            )?;
        }
        if restored_any {
            super::vocal::allocate_album_revision(&tx)?;
        }

        for change in playlist_changes {
            let current = read_playlist_rows(&tx, change.playlist_id)?;
            if current == change.after {
                write_playlist_rows(&tx, change.playlist_id, &change.before)?;
            } else if current == change.before {
                // Already restored by an interrupted rollback.
            } else {
                warnings.push(format!(
                    "回滚：歌单 {} 在瘦身后发生变化，保留当前歌单内容",
                    change.playlist_id
                ));
            }
        }
        tx.commit()?;
        Ok((revision, warnings))
    }
}
