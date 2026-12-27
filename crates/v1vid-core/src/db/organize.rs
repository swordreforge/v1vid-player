//! Atomic path relocation across every table keyed by track or media path.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::api::dto::VocalEntry;
use crate::db::Db;
use crate::db::ReferenceRelocate;
use crate::db::vocal::{
    StoredAlbumVocal, allocate_album_revision, class_from_int, delete_album_row, load_album_rows,
    read_album_row, source_from_int, write_album_row,
};
use crate::error::{Error, Result};
use crate::model::Track;

/// Lightweight organizer input: only the track columns plan/fingerprint/album
/// grouping actually read, vocal rows in the same connection lock, and the
/// legacy album rows preloaded instead of querying once per album.
pub(crate) struct OrganizerSnapshot {
    pub tracks: Vec<Track>,
    pub vocals: Vec<VocalEntry>,
    pub album_rows: HashMap<String, StoredAlbumVocal>,
}

/// Cached header-only audio tag probe used by organizer planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OrganizeProbeRow {
    pub path: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub format: String,
    pub readable: bool,
    pub album: Option<String>,
}

/// One indexed track row whose identity path (and optional CUE media path)
/// changes when its media file moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TrackPathMove {
    pub old_path: String,
    pub new_path: String,
    #[serde(default)]
    pub old_media: Option<String>,
    #[serde(default)]
    pub new_media: Option<String>,
    /// Album title before/after a split `(Instrumental)` rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_album: Option<String>,
    /// Sidecar cover path when it moved with the album directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_cover: Option<String>,
    /// Clear album-wide loudness/replay-gain aggregates after a split, since
    /// both sides no longer contain the tracks the old values were computed
    /// from. Rollback leaves them cleared for the next analysis pass.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reset_album_aggregates: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Album row identity/state change recorded in the organize journal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct AlbumKeyMove {
    pub old_key: String,
    pub new_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_row: Option<StoredAlbumVocal>,
    pub applied_row: StoredAlbumVocal,
}

/// Legacy `album_vocal` row invalidated by a mixed-album split, journaled so
/// rollback can put it back if it was not modified in the meantime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct AlbumKeyDelete {
    pub album_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_row: Option<StoredAlbumVocal>,
}

/// Applies reference path relocations inside the caller's transaction with
/// compare-and-swap semantics: a field changed externally after planning is
/// preserved with a warning rather than overwritten.
fn apply_reference_relocates(
    tx: &Connection,
    updates: &[ReferenceRelocate],
    invert: bool,
    revision: u64,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let now = crate::metadata::util::now_secs() as i64;
    for update in updates {
        let (from_virtual, to_virtual) = if invert {
            (&update.new_virtual_path, &update.old_virtual_path)
        } else {
            (&update.old_virtual_path, &update.new_virtual_path)
        };
        let (from_manifest, to_manifest) = if invert {
            (&update.new_manifest, &update.old_manifest)
        } else {
            (&update.old_manifest, &update.new_manifest)
        };
        let (from_dir, to_dir) = if invert {
            (&update.new_album_dir, &update.old_album_dir)
        } else {
            (&update.old_album_dir, &update.new_album_dir)
        };
        let (from_keeper, to_keeper) = if invert {
            (&update.new_keeper, &update.old_keeper)
        } else {
            (&update.old_keeper, &update.new_keeper)
        };
        let current = tx
            .query_row(
                "SELECT virtual_path, album_manifest, album_dir, keeper_path
                 FROM track_refs WHERE id = ?1",
                [update.id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((current_virtual, current_manifest, current_dir, current_keeper)) = current else {
            warnings.push(format!(
                "{}：引用条目已不存在，跳过路径级联：{}",
                if invert { "回滚" } else { "整理" },
                update.id
            ));
            continue;
        };
        let choose = |label: &str,
                      current_value: &str,
                      from: &str,
                      to: &str,
                      warnings: &mut Vec<String>|
         -> String {
            if current_value == from {
                to.to_string()
            } else if current_value == to {
                current_value.to_string()
            } else {
                warnings.push(format!(
                    "{}：引用 {} 的{}已被修改，保留当前值",
                    if invert { "回滚" } else { "整理" },
                    update.id,
                    label
                ));
                current_value.to_string()
            }
        };
        let next_virtual = choose(
            "virtual_path",
            &current_virtual,
            from_virtual,
            to_virtual,
            warnings,
        );
        let next_manifest = choose(
            "album_manifest",
            &current_manifest,
            from_manifest,
            to_manifest,
            warnings,
        );
        let next_dir = choose("album_dir", &current_dir, from_dir, to_dir, warnings);
        let next_keeper = choose(
            "keeper_path",
            &current_keeper,
            from_keeper,
            to_keeper,
            warnings,
        );
        if next_virtual == current_virtual
            && next_manifest == current_manifest
            && next_dir == current_dir
            && next_keeper == current_keeper
        {
            continue;
        }
        tx.execute(
            "UPDATE track_refs
             SET virtual_path = ?1, album_manifest = ?2, album_dir = ?3,
                 keeper_path = ?4, keeper_size = 0, keeper_mtime = 0,
                 checked_at = ?5, updated_at = ?5
             WHERE id = ?6",
            params![
                next_virtual,
                next_manifest,
                next_dir,
                next_keeper,
                now,
                update.id
            ],
        )?;
        tx.execute(
            "UPDATE tracks SET library_rev = ?1 WHERE path = ?2",
            params![revision as i64, next_virtual],
        )?;
    }
    Ok(())
}

fn rewrite_playlist_dir(tx: &Connection, old_dir: &str, new_dir: &str) -> Result<()> {
    if old_dir == new_dir {
        return Ok(());
    }
    let old_path = Path::new(old_dir);
    let new_path = Path::new(new_dir);
    let paths: Vec<String> = {
        let mut statement = tx.prepare("SELECT DISTINCT path FROM playlist_items")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut paths = Vec::new();
        for row in rows {
            paths.push(row?);
        }
        paths
    };
    for path in paths {
        let Ok(relative) = Path::new(&path).strip_prefix(old_path) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let rewritten = new_path.join(relative).to_string_lossy().into_owned();
        if rewritten != path {
            rename_playlist_path(tx, &path, &rewritten)?;
        }
    }
    Ok(())
}

fn rename_playlist_path(tx: &Connection, old: &str, new: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    // If a playlist already mentions the new path (for example a missing entry
    // from before the move), drop the stale duplicate so the playlist keeps one
    // slot per path.
    tx.execute(
        "DELETE FROM playlist_items
         WHERE path = ?1
           AND EXISTS (
               SELECT 1 FROM playlist_items AS existing
               WHERE existing.playlist_id = playlist_items.playlist_id
                 AND existing.path = ?2
           )",
        params![old, new],
    )?;
    tx.execute(
        "UPDATE playlist_items SET path = ?1 WHERE path = ?2",
        params![new, old],
    )?;
    Ok(())
}

/// Applies one track row move inside an open transaction.
///
/// `album` and `cover_path` use compare-and-swap semantics: if another writer
/// changed the current value since the plan was made, the current value is
/// preserved and a warning is recorded instead of silently overwriting it.
fn relocate_track_rows(
    tx: &Connection,
    moves: &[TrackPathMove],
    revision: u64,
    invert: bool,
    warnings: &mut Vec<String>,
) -> Result<usize> {
    let mut vocal_changed = 0usize;
    for path_move in moves {
        let current: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT album, cover_path FROM tracks WHERE path = ?1",
                [path_move.old_path.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((current_album, current_cover)) = current else {
            return Err(Error::Other(format!(
                "track to relocate not found: {}",
                path_move.old_path
            )));
        };

        let next_album = match (
            path_move.new_album.as_deref(),
            path_move.old_album.as_deref(),
        ) {
            (Some(new), Some(expected)) => {
                if current_album == new || current_album == expected {
                    new.to_string()
                } else {
                    warnings.push(format!(
                        "{}：曲目专辑已被修改，保留当前值（{}）：{}",
                        if invert { "回滚" } else { "整理" },
                        current_album,
                        path_move.old_path,
                    ));
                    current_album.clone()
                }
            }
            (Some(new), None) => new.to_string(),
            _ => current_album.clone(),
        };
        let next_cover = match (
            path_move.new_cover.as_deref(),
            path_move.old_cover.as_deref(),
        ) {
            (Some(new), Some(expected)) => {
                if current_cover.as_deref() == Some(new)
                    || current_cover.as_deref() == Some(expected)
                {
                    Some(new.to_string())
                } else {
                    warnings.push(format!(
                        "{}：曲目封面路径已被修改，保留当前值：{}",
                        if invert { "回滚" } else { "整理" },
                        path_move.old_path,
                    ));
                    current_cover.clone()
                }
            }
            (Some(new), None) => Some(new.to_string()),
            _ => current_cover.clone(),
        };

        let updated = tx.execute(
            "UPDATE tracks
             SET path = ?1,
                 media_path = COALESCE(?2, media_path),
                 album = ?3,
                 cover_path = ?4,
                 library_rev = ?5
             WHERE path = ?6",
            params![
                path_move.new_path,
                path_move.new_media,
                next_album,
                next_cover,
                revision as i64,
                path_move.old_path,
            ],
        )?;
        if updated != 1 {
            return Err(Error::Other(format!(
                "track to relocate not found: {}",
                path_move.old_path
            )));
        }
        if path_move.reset_album_aggregates && !invert {
            tx.execute(
                "UPDATE tracks
                 SET album_lufs = NULL,
                     album_lufs_peak = NULL,
                     rg_album_gain = NULL,
                     rg_album_peak = NULL
                 WHERE path = ?1",
                [path_move.new_path.as_str()],
            )?;
        }
        tx.execute(
            "DELETE FROM organize_probe_cache WHERE path IN (?1, ?2)",
            params![path_move.old_path, path_move.new_path],
        )?;
        vocal_changed += tx.execute(
            "UPDATE track_vocal SET path = ?1 WHERE path = ?2",
            params![path_move.new_path, path_move.old_path],
        )?;
    }
    Ok(vocal_changed)
}

/// Deletes legacy `album_vocal` rows retired by a split on apply, or restores
/// them on rollback when the key was not re-created/changed in the meantime.
fn apply_album_deletes(
    tx: &Connection,
    deletes: &[AlbumKeyDelete],
    album_revision: u64,
    invert: bool,
    warnings: &mut Vec<String>,
) -> Result<()> {
    for delete in deletes {
        let Some(old_row) = &delete.old_row else {
            continue;
        };
        let current = read_album_row(tx, &delete.album_key)?;
        if !invert {
            match current {
                Some(row) if row == *old_row => {
                    delete_album_row(tx, &delete.album_key)?;
                }
                Some(_) => warnings.push(format!(
                    "整理：专辑分类已被修改，保留当前值：{}",
                    delete.album_key
                )),
                None => {}
            }
        } else {
            match current {
                None => {
                    write_album_row(tx, old_row, album_revision)?;
                }
                Some(row) if row == *old_row => {}
                Some(_) => warnings.push(format!(
                    "回滚时专辑分类已被修改，保留当前值：{}",
                    delete.album_key
                )),
            }
        }
    }
    Ok(())
}

impl Db {
    pub(crate) fn organizer_snapshot(&self) -> Result<OrganizerSnapshot> {
        let conn = self.lock()?;
        let mut tracks = Vec::new();
        {
            let mut statement = conn.prepare(
                "SELECT path, title, artist, album, album_artist, track_no, disc_no,
                         duration_ms, cover_path, size, mtime, media_path, cue_start_ms, cue_end_ms
                 FROM tracks
                 ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, disc_no, track_no, title",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(Track {
                    path: row.get(0)?,
                    title: row.get(1)?,
                    artist: row.get(2)?,
                    album: row.get(3)?,
                    album_artist: row.get(4)?,
                    track_no: row.get::<_, Option<i64>>(5)?.map(|value| value as u32),
                    disc_no: row.get::<_, Option<i64>>(6)?.map(|value| value as u32),
                    duration_ms: row.get::<_, i64>(7)?.max(0) as u64,
                    cover_path: row.get(8)?,
                    size: row.get::<_, i64>(9)?.max(0) as u64,
                    mtime: row.get(10)?,
                    media_path: row.get(11)?,
                    cue_start_ms: row
                        .get::<_, Option<i64>>(12)?
                        .map(|value| value.max(0) as u64),
                    cue_end_ms: row
                        .get::<_, Option<i64>>(13)?
                        .map(|value| value.max(0) as u64),
                    ..Track::default()
                })
            })?;
            for row in rows {
                tracks.push(row?);
            }
        }
        super::references::attach_track_references_on(&conn, &mut tracks)?;
        let mut vocals = Vec::new();
        {
            let mut statement = conn.prepare(
                "SELECT v.path, v.class, v.score, v.source
                 FROM track_vocal AS v
                 JOIN tracks AS t ON t.path = v.path
                 ORDER BY v.path",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(VocalEntry {
                    path: row.get(0)?,
                    class: class_from_int(row.get::<_, i64>(1)?),
                    score: row.get::<_, Option<f64>>(2)?.map(|value| value as f32),
                    source: source_from_int(row.get::<_, i64>(3)?),
                    model_id: None,
                })
            })?;
            for row in rows {
                vocals.push(row?);
            }
        }
        let album_rows = load_album_rows(&conn)?;
        Ok(OrganizerSnapshot {
            tracks,
            vocals,
            album_rows,
        })
    }

    /// Loads the persistent organizer tag-probe cache. This is only a
    /// performance cache keyed by path + size + nanosecond mtime; callers
    /// still verify tag values before writing.
    pub(crate) fn organize_probe_cache(&self) -> Result<HashMap<String, OrganizeProbeRow>> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT path, size, mtime, format, readable, album FROM organize_probe_cache",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(OrganizeProbeRow {
                path: row.get(0)?,
                size: row.get::<_, i64>(1)?.max(0) as u64,
                mtime_ns: row.get(2)?,
                format: row.get(3)?,
                readable: row.get::<_, i64>(4)? != 0,
                album: row.get(5)?,
            })
        })?;
        let mut cache = HashMap::new();
        for row in rows {
            let row = row?;
            cache.insert(row.path.clone(), row);
        }
        Ok(cache)
    }

    /// Upserts fresh header-probe rows after planning. Failures here must not
    /// fail the plan because this cache is an optimization only.
    pub(crate) fn store_organize_probe_cache(&self, rows: &[OrganizeProbeRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        {
            let mut statement = tx.prepare(
                "INSERT INTO organize_probe_cache (path, size, mtime, format, readable, album)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET
                     size = excluded.size,
                     mtime = excluded.mtime,
                     format = excluded.format,
                     readable = excluded.readable,
                     album = excluded.album",
            )?;
            for row in rows {
                statement.execute(params![
                    row.path,
                    row.size as i64,
                    row.mtime_ns,
                    row.format,
                    i64::from(row.readable),
                    row.album,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn delete_organize_probe_cache_paths(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        {
            let mut statement = tx.prepare("DELETE FROM organize_probe_cache WHERE path = ?1")?;
            for path in paths {
                statement.execute([path])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves every path reference in one transaction: tracks, track_vocal,
    /// playlist items, library tombstones and revisions. On any failure the
    /// transaction rolls back and leaves the old paths untouched.
    ///
    /// Album/cover metadata changes use CAS against the expected old value and
    /// return warnings when the row changed underneath the plan. Same-path
    /// metadata-only moves keep an existing CUE `media_path` intact.
    #[allow(dead_code)] // Wrapper retained for tests/callers without references.
    pub(crate) fn relocate_paths(
        &self,
        moves: &[TrackPathMove],
        media_moves: &[(String, String)],
        album_deletes: &[AlbumKeyDelete],
        invert: bool,
    ) -> Result<(u64, Vec<String>)> {
        self.relocate_paths_with_references(moves, media_moves, album_deletes, &[], invert)
    }

    pub(crate) fn relocate_paths_with_references(
        &self,
        moves: &[TrackPathMove],
        media_moves: &[(String, String)],
        album_deletes: &[AlbumKeyDelete],
        references: &[ReferenceRelocate],
        invert: bool,
    ) -> Result<(u64, Vec<String>)> {
        if moves.is_empty()
            && media_moves.is_empty()
            && album_deletes.is_empty()
            && references.is_empty()
        {
            return Ok((self.library_revision(), Vec::new()));
        }

        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        // track_vocal references tracks(path); defer the FK check until both
        // sides have been rewritten inside this transaction.
        tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;

        let mut warnings = Vec::new();
        let vocal_changed = relocate_track_rows(&tx, moves, revision, invert, &mut warnings)?;
        if vocal_changed > 0 {
            tx.execute(
                "UPDATE vocal_state SET revision = revision + 1 WHERE id = 1",
                [],
            )?;
        }
        apply_reference_relocates(&tx, references, invert, revision, &mut warnings)?;
        if !album_deletes.is_empty() {
            let album_revision = allocate_album_revision(&tx)?;
            apply_album_deletes(&tx, album_deletes, album_revision, invert, &mut warnings)?;
        }

        for path_move in moves {
            rename_playlist_path(&tx, &path_move.old_path, &path_move.new_path)?;
        }
        for (old, new) in media_moves {
            let already = moves
                .iter()
                .any(|path_move| path_move.old_path == *old && path_move.new_path == *new);
            if !already {
                rename_playlist_path(&tx, old, new)?;
            }
        }

        for path_move in moves {
            // Old identity paths become incremental-sync tombstones; a path
            // that is alive again must not remain tombstoned.
            tx.execute(
                "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
                params![path_move.old_path, revision as i64],
            )?;
            tx.execute(
                "DELETE FROM library_deletions WHERE path = ?1",
                [path_move.new_path.as_str()],
            )?;
        }

        tx.commit()?;
        Ok((revision, warnings))
    }

    /// Album-level relocation: rewrites every track/media/playlist path under
    /// the moved album directories, updates `album_vocal` keys (restoring or
    /// deleting rows on rollback with conflict warnings) and bumps revisions in
    /// one transaction.
    #[allow(dead_code)] // Wrapper retained for tests/callers without references.
    pub(crate) fn relocate_album_paths(
        &self,
        moves: &[TrackPathMove],
        albums: &[AlbumKeyMove],
        album_deletes: &[AlbumKeyDelete],
        invert: bool,
    ) -> Result<(u64, Vec<String>)> {
        self.relocate_album_paths_with_references(moves, albums, album_deletes, &[], invert)
    }

    pub(crate) fn relocate_album_paths_with_references(
        &self,
        moves: &[TrackPathMove],
        albums: &[AlbumKeyMove],
        album_deletes: &[AlbumKeyDelete],
        references: &[ReferenceRelocate],
        invert: bool,
    ) -> Result<(u64, Vec<String>)> {
        if moves.is_empty()
            && albums.is_empty()
            && album_deletes.is_empty()
            && references.is_empty()
        {
            return Ok((self.library_revision(), Vec::new()));
        }
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;

        let mut warnings = Vec::new();
        let vocal_changed = relocate_track_rows(&tx, moves, revision, invert, &mut warnings)?;
        if vocal_changed > 0 {
            tx.execute(
                "UPDATE vocal_state SET revision = revision + 1 WHERE id = 1",
                [],
            )?;
        }
        apply_reference_relocates(&tx, references, invert, revision, &mut warnings)?;

        for album in albums {
            let (old_dir, new_dir) = if invert {
                (album.new_key.as_str(), album.old_key.as_str())
            } else {
                (album.old_key.as_str(), album.new_key.as_str())
            };
            rewrite_playlist_dir(&tx, old_dir, new_dir)?;
        }
        for path_move in moves {
            rename_playlist_path(&tx, &path_move.old_path, &path_move.new_path)?;
        }

        if !albums.is_empty() || !album_deletes.is_empty() {
            let album_revision = allocate_album_revision(&tx)?;
            for album in albums {
                if album.old_key == album.new_key {
                    continue;
                }
                if !invert {
                    let mut applied = album.applied_row.clone();
                    applied.album_key = album.new_key.clone();
                    write_album_row(&tx, &applied, album_revision)?;
                    delete_album_row(&tx, &album.old_key)?;
                } else {
                    let current = read_album_row(&tx, &album.new_key)?;
                    match current {
                        Some(row) if row == album.applied_row => {
                            delete_album_row(&tx, &album.new_key)?;
                            if let Some(old) = &album.old_row {
                                let mut restored = old.clone();
                                restored.album_key = album.old_key.clone();
                                write_album_row(&tx, &restored, album_revision)?;
                            }
                        }
                        Some(mut row) => {
                            warnings.push(format!(
                                "回滚时专辑分类已被修改，保留当前分类并移回 {}",
                                album.old_key
                            ));
                            delete_album_row(&tx, &album.new_key)?;
                            row.album_key = album.old_key.clone();
                            write_album_row(&tx, &row, album_revision)?;
                        }
                        None => {
                            if let Some(old) = &album.old_row {
                                let mut restored = old.clone();
                                restored.album_key = album.old_key.clone();
                                write_album_row(&tx, &restored, album_revision)?;
                            }
                        }
                    }
                }
            }
            apply_album_deletes(&tx, album_deletes, album_revision, invert, &mut warnings)?;
        }

        for path_move in moves {
            tx.execute(
                "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
                params![path_move.old_path, revision as i64],
            )?;
            tx.execute(
                "DELETE FROM library_deletions WHERE path = ?1",
                [path_move.new_path.as_str()],
            )?;
        }

        tx.commit()?;
        Ok((revision, warnings))
    }

    /// Whether a path currently has an indexed track row.
    pub(crate) fn has_track_path(&self, path: &str) -> Result<bool> {
        let conn = self.lock()?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM tracks WHERE path = ?1 LIMIT 1",
                [path],
                |row| row.get(0),
            )
            .ok();
        Ok(found.is_some())
    }
}
