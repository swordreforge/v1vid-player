//! Vocal/instrumental classification rows (`track_vocal` and `album_vocal`).

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::album::{self, AlbumGroup};
use crate::api::dto::{
    AlbumVocalEntry, AlbumVocalSnapshot, VocalClass, VocalCleanup, VocalEntry, VocalSnapshot,
    VocalSource,
};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::vocal::VOCAL_MODEL_ID;

const SOURCE_MODEL: i64 = 0;
const SOURCE_MANUAL: i64 = 1;

fn class_to_int(class: VocalClass) -> i64 {
    match class {
        VocalClass::Unknown => 0,
        VocalClass::Vocal => 1,
        VocalClass::Instrumental => 2,
    }
}

fn class_from_int(value: i64) -> VocalClass {
    match value {
        1 => VocalClass::Vocal,
        2 => VocalClass::Instrumental,
        _ => VocalClass::Unknown,
    }
}

fn source_from_int(value: i64) -> VocalSource {
    if value == SOURCE_MANUAL {
        VocalSource::Manual
    } else {
        VocalSource::Model
    }
}

fn allocate_vocal_revision(conn: &Connection) -> Result<u64> {
    let revision: i64 = conn.query_row(
        "UPDATE vocal_state SET revision = revision + 1 WHERE id = 1 RETURNING revision",
        [],
        |row| row.get(0),
    )?;
    Ok(revision.max(0) as u64)
}

/// One stored `album_vocal` row, also journaled for rollback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredAlbumVocal {
    pub album_key: String,
    pub class: VocalClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
    pub source: VocalSource,
    pub vocal_count: u32,
    pub instrumental_count: u32,
    pub unknown_count: u32,
    pub needs_review: bool,
    pub reviewed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub stale: bool,
    pub fingerprint: String,
}

pub(crate) fn allocate_album_revision(conn: &Connection) -> Result<u64> {
    let revision: i64 = conn.query_row(
        "UPDATE album_vocal_state SET revision = revision + 1 WHERE id = 1 RETURNING revision",
        [],
        |row| row.get(0),
    )?;
    Ok(revision.max(0) as u64)
}

fn read_album_row_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredAlbumVocal> {
    Ok(StoredAlbumVocal {
        album_key: row.get(0)?,
        class: class_from_int(row.get(1)?),
        score: row.get::<_, Option<f64>>(2)?.map(|value| value as f32),
        source: source_from_int(row.get(3)?),
        vocal_count: row.get::<_, i64>(4)?.max(0) as u32,
        instrumental_count: row.get::<_, i64>(5)?.max(0) as u32,
        unknown_count: row.get::<_, i64>(6)?.max(0) as u32,
        needs_review: row.get::<_, i64>(7)? != 0,
        reviewed: row.get::<_, i64>(8)? != 0,
        model_id: row.get(9)?,
        stale: row.get::<_, i64>(10)? != 0,
        fingerprint: row.get(11)?,
    })
}

const ALBUM_ROW_COLS: &str = "album_key, class, score, source, vocal_count, instrumental_count,
    unknown_count, needs_review, reviewed, model_id, stale, fingerprint";

pub(super) fn read_album_row(
    conn: &Connection,
    album_key: &str,
) -> Result<Option<StoredAlbumVocal>> {
    let sql = format!("SELECT {ALBUM_ROW_COLS} FROM album_vocal WHERE album_key = ?1");
    let row = conn
        .query_row(&sql, [album_key], read_album_row_from)
        .optional()?;
    Ok(row)
}

fn load_album_rows(conn: &Connection) -> Result<HashMap<String, StoredAlbumVocal>> {
    let sql = format!("SELECT {ALBUM_ROW_COLS} FROM album_vocal");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map([], read_album_row_from)?;
    let mut map = HashMap::new();
    for row in rows {
        let row = row?;
        map.insert(row.album_key.clone(), row);
    }
    Ok(map)
}

pub(super) fn write_album_row(
    conn: &Connection,
    row: &StoredAlbumVocal,
    revision: u64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO album_vocal (
             album_key, class, score, source, vocal_count, instrumental_count,
             unknown_count, needs_review, reviewed, model_id, stale, fingerprint,
             revision, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, unixepoch())
         ON CONFLICT(album_key) DO UPDATE SET
             class = excluded.class,
             score = excluded.score,
             source = excluded.source,
             vocal_count = excluded.vocal_count,
             instrumental_count = excluded.instrumental_count,
             unknown_count = excluded.unknown_count,
             needs_review = excluded.needs_review,
             reviewed = excluded.reviewed,
             model_id = excluded.model_id,
             stale = excluded.stale,
             fingerprint = excluded.fingerprint,
             revision = excluded.revision,
             updated_at = excluded.updated_at",
        params![
            row.album_key,
            class_to_int(row.class),
            row.score.map(f64::from),
            match row.source {
                VocalSource::Model => SOURCE_MODEL,
                VocalSource::Manual => SOURCE_MANUAL,
            },
            row.vocal_count as i64,
            row.instrumental_count as i64,
            row.unknown_count as i64,
            i64::from(row.needs_review),
            i64::from(row.reviewed),
            row.model_id,
            i64::from(row.stale),
            row.fingerprint,
            revision as i64,
        ],
    )?;
    Ok(())
}

pub(super) fn delete_album_row(conn: &Connection, album_key: &str) -> Result<bool> {
    Ok(conn.execute("DELETE FROM album_vocal WHERE album_key = ?1", [album_key])? > 0)
}

fn album_display(group: &AlbumGroup<'_>) -> (String, String) {
    let album = group
        .tracks
        .iter()
        .map(|track| track.album.trim())
        .find(|value| !value.is_empty())
        .unwrap_or("未知专辑")
        .to_string();
    let artist = group
        .tracks
        .iter()
        .filter_map(|track| {
            track
                .album_artist
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        })
        .next()
        .or_else(|| {
            group
                .tracks
                .iter()
                .map(|track| track.artist.as_str())
                .find(|value| !value.trim().is_empty())
        })
        .unwrap_or("")
        .to_string();
    (album, artist)
}

fn effective_album_entry(
    group: &AlbumGroup<'_>,
    vocal_map: &HashMap<&str, &VocalEntry>,
    stored: Option<&StoredAlbumVocal>,
) -> AlbumVocalEntry {
    let fingerprint = album::group_fingerprint(group);
    let cue = album::group_is_cue(group);
    let aggregate = album::aggregate_model(&group.tracks, vocal_map, cue);
    let (album, artist) = album_display(group);
    let track_count = group.tracks.len();

    if let Some(row) = stored.filter(|row| row.source == VocalSource::Manual) {
        let stale = row.fingerprint != fingerprint;
        let conflict =
            !stale && album::group_manual_conflict(&group.tracks, vocal_map, row.class, row.source);
        let needs_review = stale || conflict;
        let review_reason = if stale {
            Some("stale".into())
        } else if conflict {
            Some("manual_conflict".into())
        } else {
            None
        };
        return AlbumVocalEntry {
            album_key: group.key.clone(),
            album_dir: group.key.clone(),
            album,
            artist,
            class: row.class,
            score: row.score,
            source: VocalSource::Manual,
            vocal_count: aggregate.vocal_count,
            instrumental_count: aggregate.instrumental_count,
            unknown_count: aggregate.unknown_count,
            track_count,
            needs_review,
            reviewed: row.reviewed && !needs_review,
            stale,
            cue,
            review_reason,
            model_id: row.model_id.clone(),
        };
    }

    let stale = stored.is_some_and(|row| row.fingerprint != fingerprint);
    let needs_review = aggregate.needs_review || stale || cue;
    let review_reason = if cue {
        Some("cue_needs_manual".into())
    } else if stale {
        Some("stale".into())
    } else if aggregate.needs_review {
        Some("needs_review".into())
    } else {
        None
    };
    AlbumVocalEntry {
        album_key: group.key.clone(),
        album_dir: group.key.clone(),
        album,
        artist,
        class: aggregate.class,
        score: aggregate.score,
        source: VocalSource::Model,
        vocal_count: aggregate.vocal_count,
        instrumental_count: aggregate.instrumental_count,
        unknown_count: aggregate.unknown_count,
        track_count,
        needs_review,
        reviewed: false,
        stale,
        cue,
        review_reason,
        model_id: stored.and_then(|row| row.model_id.clone()),
    }
}

impl Db {
    /// Full vocal map. Revision changes only when `track_vocal` changes.
    pub fn vocal_snapshot(&self) -> Result<VocalSnapshot> {
        let conn = self.lock()?;
        let revision: i64 =
            conn.query_row("SELECT revision FROM vocal_state WHERE id = 1", [], |row| {
                row.get(0)
            })?;
        let mut statement = conn.prepare(
            "SELECT v.path, v.class, v.score, v.source, v.model_id,
                    v.analyzed_mtime, v.analyzed_size, t.mtime, t.size
             FROM track_vocal AS v
             JOIN tracks AS t ON t.path = v.path
             ORDER BY v.path",
        )?;
        let rows = statement.query_map([], |row| {
            let source = source_from_int(row.get::<_, i64>(3)?);
            let analyzed_mtime: Option<i64> = row.get(5)?;
            let analyzed_size: Option<i64> = row.get(6)?;
            let track_mtime: i64 = row.get(7)?;
            let track_size: i64 = row.get(8)?;
            let stale = source == VocalSource::Model
                && (analyzed_mtime != Some(track_mtime) || analyzed_size != Some(track_size));
            Ok(VocalEntry {
                path: row.get(0)?,
                class: class_from_int(row.get::<_, i64>(1)?),
                score: row.get::<_, Option<f64>>(2)?.map(|value| value as f32),
                source,
                model_id: row.get(4)?,
                stale,
            })
        })?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(VocalSnapshot {
            revision: revision.max(0) as u64,
            entries,
        })
    }

    /// Store a model result. Manual rows are never overwritten by the job.
    pub fn set_vocal_model(
        &self,
        path: &str,
        class: VocalClass,
        score: f32,
        model_id: &str,
        mtime: i64,
        size: u64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        let revision = allocate_vocal_revision(&transaction)?;
        allocate_album_revision(&transaction)?;
        transaction.execute(
            "INSERT INTO track_vocal (
                 path, class, score, source, model_id,
                 analyzed_mtime, analyzed_size, revision, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, unixepoch())
             ON CONFLICT(path) DO UPDATE SET
                 class = excluded.class,
                 score = excluded.score,
                 source = excluded.source,
                 model_id = excluded.model_id,
                 analyzed_mtime = excluded.analyzed_mtime,
                 analyzed_size = excluded.analyzed_size,
                 revision = excluded.revision,
                 updated_at = excluded.updated_at
             WHERE track_vocal.source != ?9",
            params![
                path,
                class_to_int(class),
                score as f64,
                SOURCE_MODEL,
                model_id,
                mtime,
                size as i64,
                revision as i64,
                SOURCE_MANUAL,
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Write a manual override. It wins over future model runs.
    pub fn set_vocal_manual(&self, path: &str, class: VocalClass) -> Result<u64> {
        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        let track = transaction
            .query_row(
                "SELECT mtime, size FROM tracks WHERE path = ?1",
                [path],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::Other(format!("track not found: {path}")))?;
        let revision = allocate_vocal_revision(&transaction)?;
        allocate_album_revision(&transaction)?;
        transaction.execute(
            "INSERT INTO track_vocal (
                 path, class, score, source, model_id,
                 analyzed_mtime, analyzed_size, revision, updated_at
             ) VALUES (?1, ?2, NULL, ?3, NULL, ?4, ?5, ?6, unixepoch())
             ON CONFLICT(path) DO UPDATE SET
                 class = excluded.class,
                 score = NULL,
                 source = excluded.source,
                 model_id = NULL,
                 analyzed_mtime = excluded.analyzed_mtime,
                 analyzed_size = excluded.analyzed_size,
                 revision = excluded.revision,
                 updated_at = excluded.updated_at",
            params![
                path,
                class_to_int(class),
                SOURCE_MANUAL,
                track.0,
                track.1,
                revision as i64,
            ],
        )?;
        transaction.commit()?;
        Ok(revision)
    }

    /// Delete vocal rows for paths being removed; bumps the vocal revision when
    /// anything disappeared. Call inside the caller's transaction before the
    /// `tracks` rows are deleted (the FK cascade is a second safety net).
    pub(super) fn delete_vocal_for_paths(conn: &Connection, paths: &[&str]) -> Result<()> {
        let mut removed = false;
        {
            let mut statement = conn.prepare("DELETE FROM track_vocal WHERE path = ?1")?;
            for path in paths {
                if statement.execute([path])? > 0 {
                    removed = true;
                }
            }
        }
        if removed {
            allocate_vocal_revision(conn)?;
            allocate_album_revision(conn)?;
        }
        Ok(())
    }

    /// Removes stale/orphan classification records across the whole library.
    pub fn cleanup_stale_vocal(&self) -> Result<VocalCleanup> {
        self.cleanup_stale_vocal_scoped(None)
    }

    /// Removes stale records caused by metadata rewrites for specific audio
    /// paths, plus globally orphaned rows and stale `album_vocal` rows for the
    /// affected album directories. Fresh rows and manual verdicts are kept.
    pub fn cleanup_stale_vocal_for_paths(&self, paths: &[String]) -> Result<VocalCleanup> {
        self.cleanup_stale_vocal_scoped(Some(paths))
    }

    fn cleanup_stale_vocal_scoped(&self, scope: Option<&[String]>) -> Result<VocalCleanup> {
        let tracks = self.list_tracks()?;
        let groups = album::album_groups(&tracks);
        let fingerprints: HashMap<String, String> = groups
            .iter()
            .map(|group| (group.key.clone(), album::group_fingerprint(group)))
            .collect();
        let scoped_paths: Option<HashSet<&str>> =
            scope.map(|paths| paths.iter().map(String::as_str).collect::<HashSet<&str>>());
        let scoped_albums: Option<HashSet<String>> = scope.map(|paths| {
            paths
                .iter()
                .map(|path| {
                    album::album_key(&album::album_dir_for_media(std::path::Path::new(path)))
                })
                .collect()
        });
        let conn = self.lock()?;
        let transaction = conn.unchecked_transaction()?;
        let mut result = VocalCleanup::default();

        // Orphan per-track rows (path no longer indexed) are always invalid.
        let orphan_paths: Vec<String> = {
            let mut statement = transaction.prepare(
                "SELECT v.path FROM track_vocal AS v
                 WHERE NOT EXISTS (SELECT 1 FROM tracks AS t WHERE t.path = v.path)",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()?
        };
        {
            let mut delete = transaction.prepare("DELETE FROM track_vocal WHERE path = ?1")?;
            for path in &orphan_paths {
                result.orphan_tracks += delete.execute([path])?;
            }
        }

        // Stale model rows: source=model and file mtime/size changed since
        // analysis (for example after metadata completion rewrote tags).
        let stale_paths: Vec<String> = {
            let mut statement = transaction.prepare(
                "SELECT v.path FROM track_vocal AS v
                 JOIN tracks AS t ON t.path = v.path
                 WHERE v.source = ?1
                   AND (v.analyzed_mtime IS NULL OR v.analyzed_mtime != t.mtime
                        OR v.analyzed_size IS NULL OR v.analyzed_size != t.size)",
            )?;
            let rows = statement.query_map(params![SOURCE_MODEL], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()?
        };
        {
            let mut delete = transaction.prepare("DELETE FROM track_vocal WHERE path = ?1")?;
            for path in &stale_paths {
                if scoped_paths
                    .as_ref()
                    .is_some_and(|set| !set.contains(path.as_str()))
                {
                    continue;
                }
                result.stale_tracks += delete.execute([path])?;
            }
        }

        let album_rows = load_album_rows(&transaction)?;
        for row in album_rows.values() {
            let is_orphan = !fingerprints.contains_key(&row.album_key);
            let is_stale = !is_orphan
                && (row.stale || fingerprints.get(&row.album_key) != Some(&row.fingerprint));
            if is_orphan {
                result.orphan_albums +=
                    usize::from(delete_album_row(&transaction, &row.album_key)?);
            } else if is_stale {
                if scoped_albums
                    .as_ref()
                    .is_some_and(|set| !set.contains(&row.album_key))
                {
                    continue;
                }
                result.stale_albums += usize::from(delete_album_row(&transaction, &row.album_key)?);
            }
        }

        if result.stale_tracks + result.orphan_tracks > 0 {
            allocate_vocal_revision(&transaction)?;
        }
        if result.stale_albums + result.orphan_albums > 0 {
            allocate_album_revision(&transaction)?;
        }
        transaction.commit()?;
        Ok(result)
    }

    /// Current album classification view: stored rows combined with live
    /// membership, per-track rows and staleness. Read-only.
    pub fn album_vocal_snapshot(&self) -> Result<AlbumVocalSnapshot> {
        let tracks = self.list_tracks()?;
        let vocal_snapshot = self.vocal_snapshot()?;
        let vocal_map: HashMap<&str, &VocalEntry> = vocal_snapshot
            .entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry))
            .collect();

        let conn = self.lock()?;
        let revision: i64 = conn.query_row(
            "SELECT revision FROM album_vocal_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let rows = load_album_rows(&conn)?;
        let groups = album::album_groups(&tracks);
        let entries = groups
            .iter()
            .map(|group| effective_album_entry(group, &vocal_map, rows.get(&group.key)))
            .collect();
        Ok(AlbumVocalSnapshot {
            revision: revision.max(0) as u64,
            entries,
        })
    }

    /// Recomputes model album rows after a classification run. Manual rows
    /// always win and are skipped.
    pub fn refresh_album_vocal_model(&self) -> Result<u64> {
        let tracks = self.list_tracks()?;
        let vocal_snapshot = self.vocal_snapshot()?;
        let vocal_map: HashMap<&str, &VocalEntry> = vocal_snapshot
            .entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry))
            .collect();
        let groups = album::album_groups(&tracks);

        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let existing = load_album_rows(&tx)?;
        let current_keys: HashSet<&str> = groups.iter().map(|group| group.key.as_str()).collect();
        let mut writes: Vec<StoredAlbumVocal> = Vec::new();
        for group in &groups {
            if existing
                .get(&group.key)
                .is_some_and(|row| row.source == VocalSource::Manual)
            {
                continue;
            }
            let candidate = model_album_row(group, &vocal_map);
            if existing.get(&group.key) != Some(&candidate) {
                writes.push(candidate);
            }
        }
        let remove_orphans: Vec<String> = existing
            .values()
            .filter(|row| {
                row.source == VocalSource::Model && !current_keys.contains(row.album_key.as_str())
            })
            .map(|row| row.album_key.clone())
            .collect();
        if writes.is_empty() && remove_orphans.is_empty() {
            let revision: i64 = tx.query_row(
                "SELECT revision FROM album_vocal_state WHERE id = 1",
                [],
                |row| row.get(0),
            )?;
            return Ok(revision.max(0) as u64);
        }
        let revision = allocate_album_revision(&tx)?;
        for row in &writes {
            write_album_row(&tx, row, revision)?;
        }
        for key in &remove_orphans {
            delete_album_row(&tx, key)?;
        }
        tx.commit()?;
        Ok(revision)
    }

    /// Manual album decision: `vocal`/`instrumental` or `unknown` (暂不整理).
    pub fn set_album_manual(&self, album_key: &str, class: VocalClass) -> Result<u64> {
        let tracks = self.list_tracks()?;
        let vocal_snapshot = self.vocal_snapshot()?;
        let vocal_map: HashMap<&str, &VocalEntry> = vocal_snapshot
            .entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry))
            .collect();
        let groups = album::album_groups(&tracks);
        let group = groups
            .iter()
            .find(|group| group.key == album_key)
            .ok_or_else(|| Error::Other(format!("album not found: {album_key}")))?;
        let aggregate =
            album::aggregate_model(&group.tracks, &vocal_map, album::group_is_cue(group));
        let row = StoredAlbumVocal {
            album_key: album_key.to_string(),
            class,
            score: None,
            source: VocalSource::Manual,
            vocal_count: aggregate.vocal_count as u32,
            instrumental_count: aggregate.instrumental_count as u32,
            unknown_count: aggregate.unknown_count as u32,
            needs_review: false,
            reviewed: true,
            model_id: None,
            stale: false,
            fingerprint: album::group_fingerprint(group),
        };
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let revision = allocate_album_revision(&tx)?;
        write_album_row(&tx, &row, revision)?;
        tx.commit()?;
        Ok(revision)
    }

    /// Stored album row for planning/journaling.
    pub(crate) fn album_vocal_row(&self, album_key: &str) -> Result<Option<StoredAlbumVocal>> {
        let conn = self.lock()?;
        read_album_row(&conn, album_key)
    }
}

fn model_album_row(
    group: &AlbumGroup<'_>,
    vocal_map: &HashMap<&str, &VocalEntry>,
) -> StoredAlbumVocal {
    let aggregate = album::aggregate_model(&group.tracks, vocal_map, album::group_is_cue(group));
    StoredAlbumVocal {
        album_key: group.key.clone(),
        class: aggregate.class,
        score: aggregate.score,
        source: VocalSource::Model,
        vocal_count: aggregate.vocal_count as u32,
        instrumental_count: aggregate.instrumental_count as u32,
        unknown_count: aggregate.unknown_count as u32,
        needs_review: aggregate.needs_review,
        reviewed: false,
        model_id: Some(VOCAL_MODEL_ID.to_string()),
        stale: false,
        fingerprint: album::group_fingerprint(group),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;

    fn open_temp(name: &str) -> (Db, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("v1vid-vocal-db-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        (Db::open(&path).unwrap(), path)
    }

    fn track(path: &str, mtime: i64, size: u64) -> Track {
        Track {
            path: path.into(),
            mtime,
            size,
            ..Track::default()
        }
    }

    #[test]
    fn model_result_tracks_revision_and_staleness() {
        let (db, file) = open_temp("model");
        db.upsert_track(&track("/music/a.flac", 10, 100)).unwrap();
        let initial = db.vocal_snapshot().unwrap().revision;
        db.set_vocal_model(
            "/music/a.flac",
            VocalClass::Vocal,
            0.91,
            "musicnn-mtt-v1",
            10,
            100,
        )
        .unwrap();
        let snapshot = db.vocal_snapshot().unwrap();
        assert_eq!(snapshot.revision, initial + 1);
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].class, VocalClass::Vocal);
        assert_eq!(snapshot.entries[0].source, VocalSource::Model);
        assert!(!snapshot.entries[0].stale);
        assert_eq!(snapshot.entries[0].score, Some(0.91));

        db.upsert_track(&track("/music/a.flac", 11, 100)).unwrap();
        assert!(db.vocal_snapshot().unwrap().entries[0].stale);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn manual_override_wins_over_later_model_writes() {
        let (db, file) = open_temp("manual");
        db.upsert_track(&track("/music/a.flac", 10, 100)).unwrap();
        db.set_vocal_manual("/music/a.flac", VocalClass::Instrumental)
            .unwrap();
        db.set_vocal_model(
            "/music/a.flac",
            VocalClass::Vocal,
            0.99,
            "musicnn-mtt-v1",
            10,
            100,
        )
        .unwrap();
        let entry = &db.vocal_snapshot().unwrap().entries[0];
        assert_eq!(entry.class, VocalClass::Instrumental);
        assert_eq!(entry.source, VocalSource::Manual);
        assert_eq!(entry.score, None);
        assert!(!entry.stale);

        assert!(
            db.set_vocal_manual("/music/missing.flac", VocalClass::Vocal)
                .is_err()
        );
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn album_rows_gate_disagreement_conflicts_and_stale_metadata() {
        let (db, file) = open_temp("album-gate");
        let a = track("/music/Album/01.flac", 10, 100);
        let b = track("/music/Album/02.flac", 10, 100);
        db.upsert_track(&a).unwrap();
        db.upsert_track(&b).unwrap();
        db.set_vocal_model(&a.path, VocalClass::Vocal, 0.9, "musicnn-mtt-v1", 10, 100)
            .unwrap();
        db.set_vocal_model(
            &b.path,
            VocalClass::Instrumental,
            0.1,
            "musicnn-mtt-v1",
            10,
            100,
        )
        .unwrap();
        let snapshot = db.album_vocal_snapshot().unwrap();
        let entry = &snapshot.entries[0];
        assert_eq!(entry.album_key, "/music/Album");
        assert_eq!(entry.class, VocalClass::Unknown);
        assert!(entry.needs_review);
        assert_eq!(entry.review_reason.as_deref(), Some("needs_review"));

        db.set_vocal_model(&b.path, VocalClass::Vocal, 0.8, "musicnn-mtt-v1", 10, 100)
            .unwrap();
        db.refresh_album_vocal_model().unwrap();
        let entry = &db.album_vocal_snapshot().unwrap().entries[0];
        assert_eq!(entry.class, VocalClass::Vocal);
        assert!(!entry.needs_review);
        assert_eq!(entry.source, VocalSource::Model);

        db.set_album_manual("/music/Album", VocalClass::Vocal)
            .unwrap();
        db.set_vocal_manual(&b.path, VocalClass::Instrumental)
            .unwrap();
        let entry = &db.album_vocal_snapshot().unwrap().entries[0];
        assert_eq!(entry.class, VocalClass::Vocal);
        assert_eq!(entry.source, VocalSource::Manual);
        assert!(entry.needs_review);
        assert_eq!(entry.review_reason.as_deref(), Some("manual_conflict"));

        db.set_vocal_manual(&b.path, VocalClass::Vocal).unwrap();
        let entry = &db.album_vocal_snapshot().unwrap().entries[0];
        assert!(!entry.needs_review);

        // A file metadata change makes the manual album decision stale.
        db.upsert_track(&track("/music/Album/01.flac", 11, 100))
            .unwrap();
        let entry = &db.album_vocal_snapshot().unwrap().entries[0];
        assert!(entry.stale);
        assert!(entry.needs_review);
        assert_eq!(entry.review_reason.as_deref(), Some("stale"));

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn deleting_a_track_removes_its_vocal_row_and_bumps_revision() {
        let (db, file) = open_temp("delete");
        db.upsert_track(&track("/music/a.flac", 10, 100)).unwrap();
        db.set_vocal_model(
            "/music/a.flac",
            VocalClass::Instrumental,
            0.1,
            "musicnn-mtt-v1",
            10,
            100,
        )
        .unwrap();
        let before = db.vocal_snapshot().unwrap().revision;
        assert!(db.remove_track_by_path("/music/a.flac").unwrap());
        let snapshot = db.vocal_snapshot().unwrap();
        assert!(snapshot.entries.is_empty());
        assert_eq!(snapshot.revision, before + 1);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn cleanup_removes_stale_model_and_orphan_album_rows_but_keeps_manual() {
        let (db, file) = open_temp("cleanup");
        let a = track("/music/Album/01.flac", 10, 100);
        let b = track("/music/Album/02.flac", 10, 100);
        let c = track("/music/Other/01.flac", 10, 100);
        db.upsert_track(&a).unwrap();
        db.upsert_track(&b).unwrap();
        db.upsert_track(&c).unwrap();
        db.set_vocal_model(&a.path, VocalClass::Vocal, 0.9, "musicnn-mtt-v1", 10, 100)
            .unwrap();
        db.set_vocal_manual(&b.path, VocalClass::Instrumental)
            .unwrap();
        db.set_vocal_model(
            &c.path,
            VocalClass::Instrumental,
            0.1,
            "musicnn-mtt-v1",
            10,
            100,
        )
        .unwrap();
        db.refresh_album_vocal_model().unwrap();
        // Add an orphan legacy album row directly.
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO album_vocal (album_key, class, source, fingerprint, revision)
             VALUES ('/music/Gone', 1, 0, 'old', 1)",
            [],
        )
        .unwrap();
        drop(conn);
        // Metadata rewrite changed mtimes/sizes; manual row must survive.
        db.upsert_track(&track(&a.path, 11, 101)).unwrap();
        db.upsert_track(&track(&b.path, 11, 101)).unwrap();
        db.upsert_track(&track(&c.path, 11, 101)).unwrap();
        let before = db.vocal_snapshot().unwrap();
        assert_eq!(before.entries.len(), 3);
        assert!(before.entries.iter().any(|entry| entry.stale));

        let cleanup = db.cleanup_stale_vocal().unwrap();
        assert_eq!(cleanup.stale_tracks, 2, "{cleanup:?}");
        assert_eq!(cleanup.orphan_tracks, 0);
        assert_eq!(cleanup.orphan_albums, 1, "{cleanup:?}");
        assert!(cleanup.stale_albums >= 1, "{cleanup:?}");
        let after = db.vocal_snapshot().unwrap();
        assert_eq!(after.revision, before.revision + 1);
        assert_eq!(after.entries.len(), 1);
        assert_eq!(after.entries[0].path, b.path);
        assert_eq!(after.entries[0].source, VocalSource::Manual);
        assert!(!after.entries[0].stale);
        assert_eq!(db.album_vocal_row("/music/Gone").unwrap(), None);
        let _ = std::fs::remove_file(&file);
    }
}
