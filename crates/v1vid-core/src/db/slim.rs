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

/// One original physical track converted into a virtual album-reference row.
#[derive(Debug, Clone)]
pub(crate) struct SlimPreserveDb {
    pub original: Track,
    /// Raw DB row (reference fields are stored in `track_refs`, not `tracks`).
    pub virtual_track: Track,
    pub reference: crate::db::TrackReferenceRow,
}

/// One existing reference repointed to an alternative keeper in the same plan.
#[derive(Debug, Clone)]
pub(crate) struct SlimRepointDb {
    pub reference_id: String,
    pub old_keeper: String,
    pub new_keeper: String,
}

#[derive(Debug, Clone)]
pub(crate) struct SlimRestorePreserve {
    pub reference_id: String,
    pub virtual_track: Track,
}

/// One journal entry to restore during rollback.
#[derive(Debug, Clone)]
pub(crate) struct SlimRestoreEntry {
    pub track: Track,
    pub vocal: Option<SlimVocalSnapshot>,
    pub preserve: Option<SlimRestorePreserve>,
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

    /// Removes/updates tracks, playlists, references and tombstones in one
    /// transaction. Preserved entries are converted in place from physical
    /// rows to virtual reference rows and get a `track_refs` projection; their
    /// original `track_vocal` rows are deleted (the keeper owns verdicts).
    pub(crate) fn slim_apply_db(
        &self,
        remove_paths: &[String],
        playlist_changes: &[SlimPlaylistChange],
        preserves: &[SlimPreserveDb],
        repoints: &[SlimRepointDb],
    ) -> Result<u64> {
        if remove_paths.is_empty() && preserves.is_empty() && repoints.is_empty() {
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
        for preserve in preserves {
            let path = &preserve.original.path;
            let existing = super::tracks::track_by_path_on(&tx, path)?
                .ok_or_else(|| Error::Other(format!("曲目已不在曲库中：{path}")))?;
            if !track_matches_snapshot(&existing, &preserve.original) {
                return Err(Error::Other(format!(
                    "曲目在计划后发生变化，请重新生成计划：{path}"
                )));
            }
            let collision: i64 = tx.query_row(
                "SELECT COUNT(*) FROM track_refs WHERE id = ?1 OR virtual_path = ?2",
                params![preserve.reference.id, path],
                |row| row.get(0),
            )?;
            if collision > 0 {
                return Err(Error::Other(format!(
                    "引用路径或 id 已存在，拒绝覆盖：{path}"
                )));
            }
        }
        for repoint in repoints {
            let row = super::references::track_reference_row_by_id_on(&tx, &repoint.reference_id)?
                .ok_or_else(|| {
                    Error::Other(format!(
                        "引用已不在曲库中，请重新生成计划：{}",
                        repoint.reference_id
                    ))
                })?;
            if row.keeper_path != repoint.old_keeper {
                return Err(Error::Other(format!(
                    "引用的 keeper 在计划后发生变化：{}",
                    repoint.reference_id
                )));
            }
        }

        for change in playlist_changes {
            write_playlist_rows(&tx, change.playlist_id, &change.after)?;
        }

        let mut vocal_paths: Vec<&str> = remove_paths.iter().map(String::as_str).collect();
        vocal_paths.extend(
            preserves
                .iter()
                .map(|preserve| preserve.original.path.as_str()),
        );
        Db::delete_vocal_for_paths(&tx, &vocal_paths)?;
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
        for preserve in preserves {
            super::tracks::upsert_row(&tx, &preserve.virtual_track, revision)?;
            super::references::upsert_track_reference_on(&tx, &preserve.reference)?;
        }
        let updated_at = crate::metadata::util::now_secs() as i64;
        for repoint in repoints {
            let changed = super::references::update_track_reference_keeper_on(
                &tx,
                &repoint.reference_id,
                &repoint.old_keeper,
                &repoint.new_keeper,
                updated_at,
            )?;
            if changed != 1 {
                return Err(Error::Other(format!(
                    "重指向引用的 keeper 失败：{}",
                    repoint.reference_id
                )));
            }
        }
        super::vocal::allocate_album_revision(&tx)?;
        tx.commit()?;
        Ok(revision)
    }

    /// Restores track rows, their journaled `track_vocal` snapshots, clears
    /// tombstones and restores playlist slots. Preserved entries first verify
    /// the current virtual row/reference still matches what slim wrote, then
    /// delete the reference and restore the physical row. If a track/playlist
    /// was changed externally after apply, conflicting playlist changes are
    /// skipped with a warning rather than overwritten; a conflicting track row
    /// is an error.
    pub(crate) fn slim_restore_db(
        &self,
        entries: &[SlimRestoreEntry],
        playlist_changes: &[SlimPlaylistChange],
        repoint_reverts: &[SlimRepointDb],
    ) -> Result<(u64, Vec<String>)> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;
        let mut warnings = Vec::new();
        let mut restored_any = false;
        let mut vocal_changed = false;

        for entry in entries {
            let track = &entry.track;
            let existing = super::tracks::track_by_path_on(&tx, &track.path)?;
            if let Some(preserve) = &entry.preserve {
                match existing {
                    Some(current) if track_matches_snapshot(&current, &preserve.virtual_track) => {
                        if let Some(reference) =
                            super::references::track_reference_row_by_virtual_path_on(
                                &tx,
                                &track.path,
                            )?
                            && reference.id != preserve.reference_id
                        {
                            return Err(Error::Other(format!(
                                "回滚冲突：引用条目已被替换：{}",
                                track.path
                            )));
                        }
                        if let Some(reference) = super::references::track_reference_row_by_id_on(
                            &tx,
                            &preserve.reference_id,
                        )? && reference.virtual_path != track.path
                        {
                            return Err(Error::Other(format!(
                                "回滚冲突：引用 id 已指向其他路径：{}",
                                preserve.reference_id
                            )));
                        }
                        super::references::delete_track_reference_on(&tx, &preserve.reference_id)?;
                        super::tracks::upsert_row(&tx, track, revision)?;
                        restored_any = true;
                    }
                    Some(current) if track_matches_snapshot(&current, track) => {
                        if super::references::track_reference_row_by_id_on(
                            &tx,
                            &preserve.reference_id,
                        )?
                        .is_some()
                        {
                            return Err(Error::Other(format!(
                                "回滚冲突：物理曲目行已恢复但引用仍存在：{}",
                                track.path
                            )));
                        }
                    }
                    Some(_) => {
                        return Err(Error::Other(format!(
                            "回滚冲突：引用曲目已变化：{}",
                            track.path
                        )));
                    }
                    None => {
                        if let Some(reference) = super::references::track_reference_row_by_id_on(
                            &tx,
                            &preserve.reference_id,
                        )? {
                            return Err(Error::Other(format!(
                                "回滚冲突：虚拟曲目缺失但引用仍存在：{}（{}）",
                                track.path, reference.virtual_path
                            )));
                        }
                        super::tracks::upsert_row(&tx, track, revision)?;
                        restored_any = true;
                    }
                }
            } else {
                match existing {
                    Some(current) if track_matches_snapshot(&current, track) => {}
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
            }
            if let Some(snapshot) = &entry.vocal {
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
        let updated_at = crate::metadata::util::now_secs() as i64;
        for repoint in repoint_reverts {
            let Some(row) =
                super::references::track_reference_row_by_id_on(&tx, &repoint.reference_id)?
            else {
                warnings.push(format!(
                    "回滚：引用条目已不存在，无法恢复 keeper：{}",
                    repoint.reference_id
                ));
                continue;
            };
            if row.keeper_path == repoint.new_keeper {
                let changed = super::references::update_track_reference_keeper_on(
                    &tx,
                    &repoint.reference_id,
                    &repoint.new_keeper,
                    &repoint.old_keeper,
                    updated_at,
                )?;
                if changed != 1 {
                    return Err(Error::Other(format!(
                        "回滚引用 keeper 失败：{}",
                        repoint.reference_id
                    )));
                }
            } else if row.keeper_path != repoint.old_keeper {
                warnings.push(format!(
                    "回滚：引用 {} 的 keeper 已被外部修改，保留当前值 {}",
                    repoint.reference_id, row.keeper_path
                ));
            }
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
