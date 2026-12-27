//! SQLite persistence for album references (`track_refs`).
//!
//! The manifest on disk remains the durable declaration; these rows are the
//! runtime projection used by scan/UI/player once R2/R3 wire them in.

// R2/R3 wire this staged DB projection into scan/tracks/cascade.
#![allow(dead_code)]

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::model::Track;
use crate::references::{
    ReferenceIdentity, ReferenceIdentityAlgorithm, ReferenceIdentityKind, ReferenceState,
    TrackReference,
};

use super::Db;

const COLUMNS: &str = "id, virtual_path, album_manifest, album_dir, keeper_path, \
                       identity_kind, identity_algorithm, identity_value, duration_ms, \
                       state, invalid_code, invalid_detail, checked_at, created_at, updated_at, \
                       keeper_size, keeper_mtime";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrackReferenceRow {
    pub id: String,
    pub virtual_path: String,
    pub album_manifest: String,
    pub album_dir: String,
    pub keeper_path: String,
    /// Cached keeper file version for the scan identity quick path.
    pub keeper_size: u64,
    pub keeper_mtime: i64,
    pub identity: ReferenceIdentity,
    pub state: ReferenceState,
    pub invalid_code: Option<String>,
    pub invalid_detail: Option<String>,
    pub checked_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Path relocation for one `track_refs` row, journaled by organizer apply /
/// rollback and applied in the same transaction as `tracks` path changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReferenceRelocate {
    pub id: String,
    pub old_virtual_path: String,
    pub new_virtual_path: String,
    pub old_manifest: String,
    pub new_manifest: String,
    pub old_album_dir: String,
    pub new_album_dir: String,
    pub old_keeper: String,
    pub new_keeper: String,
}

struct RawTrackReference {
    id: String,
    virtual_path: String,
    album_manifest: String,
    album_dir: String,
    keeper_path: String,
    identity_kind: i64,
    identity_algorithm: i64,
    identity_value: Vec<u8>,
    duration_ms: i64,
    state: String,
    invalid_code: Option<String>,
    invalid_detail: Option<String>,
    checked_at: i64,
    created_at: i64,
    updated_at: i64,
    keeper_size: i64,
    keeper_mtime: i64,
}

fn raw_from_row(row: &Row<'_>) -> rusqlite::Result<RawTrackReference> {
    Ok(RawTrackReference {
        id: row.get(0)?,
        virtual_path: row.get(1)?,
        album_manifest: row.get(2)?,
        album_dir: row.get(3)?,
        keeper_path: row.get(4)?,
        identity_kind: row.get(5)?,
        identity_algorithm: row.get(6)?,
        identity_value: row.get(7)?,
        duration_ms: row.get(8)?,
        state: row.get(9)?,
        invalid_code: row.get(10)?,
        invalid_detail: row.get(11)?,
        checked_at: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        keeper_size: row.get(15)?,
        keeper_mtime: row.get(16)?,
    })
}

fn convert_raw(raw: RawTrackReference) -> Result<TrackReferenceRow> {
    let kind = ReferenceIdentityKind::from_u8(
        u8::try_from(raw.identity_kind)
            .map_err(|_| Error::Other("track_refs identity_kind out of range".into()))?,
    )?;
    let algorithm = ReferenceIdentityAlgorithm::from_id(
        u16::try_from(raw.identity_algorithm)
            .map_err(|_| Error::Other("track_refs identity_algorithm out of range".into()))?,
    )?;
    let value: [u8; 32] = raw
        .identity_value
        .try_into()
        .map_err(|_| Error::Other("track_refs identity_value is not 32 bytes".into()))?;
    let duration_ms = u64::try_from(raw.duration_ms)
        .map_err(|_| Error::Other("track_refs duration_ms is negative".into()))?;
    let identity = ReferenceIdentity {
        kind,
        algorithm,
        value,
        duration_ms,
    };
    identity.validate()?;
    let state = ReferenceState::parse(&raw.state)
        .ok_or_else(|| Error::Other(format!("track_refs unknown state: {}", raw.state)))?;
    Ok(TrackReferenceRow {
        id: raw.id,
        virtual_path: raw.virtual_path,
        album_manifest: raw.album_manifest,
        album_dir: raw.album_dir,
        keeper_path: raw.keeper_path,
        keeper_size: raw.keeper_size.max(0) as u64,
        keeper_mtime: raw.keeper_mtime,
        identity,
        state,
        invalid_code: raw.invalid_code,
        invalid_detail: raw.invalid_detail,
        checked_at: raw.checked_at,
        created_at: raw.created_at,
        updated_at: raw.updated_at,
    })
}

pub(super) fn upsert_track_reference_on(
    conn: &Connection,
    reference: &TrackReferenceRow,
) -> Result<()> {
    reference.identity.validate()?;
    conn.execute(
        "INSERT INTO track_refs (
            id, virtual_path, album_manifest, album_dir, keeper_path,
            identity_kind, identity_algorithm, identity_value, duration_ms,
            state, invalid_code, invalid_detail, checked_at, created_at, updated_at,
            keeper_size, keeper_mtime
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17
         )
         ON CONFLICT(id) DO UPDATE SET
            virtual_path = excluded.virtual_path,
            album_manifest = excluded.album_manifest,
            album_dir = excluded.album_dir,
            keeper_path = excluded.keeper_path,
            identity_kind = excluded.identity_kind,
            identity_algorithm = excluded.identity_algorithm,
            identity_value = excluded.identity_value,
            duration_ms = excluded.duration_ms,
            state = excluded.state,
            invalid_code = excluded.invalid_code,
            invalid_detail = excluded.invalid_detail,
            checked_at = excluded.checked_at,
            updated_at = excluded.updated_at,
            keeper_size = excluded.keeper_size,
            keeper_mtime = excluded.keeper_mtime",
        params![
            reference.id,
            reference.virtual_path,
            reference.album_manifest,
            reference.album_dir,
            reference.keeper_path,
            reference.identity.kind.as_u8(),
            reference.identity.algorithm.id(),
            reference.identity.value.as_slice(),
            reference.identity.duration_ms as i64,
            reference.state.as_str(),
            reference.invalid_code,
            reference.invalid_detail,
            reference.checked_at,
            reference.created_at,
            reference.updated_at,
            reference.keeper_size as i64,
            reference.keeper_mtime,
        ],
    )?;
    Ok(())
}

pub(super) fn update_track_reference_keeper_on(
    conn: &Connection,
    id: &str,
    expected_keeper: &str,
    new_keeper: &str,
    updated_at: i64,
) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE track_refs
         SET keeper_path = ?3, keeper_size = 0, keeper_mtime = 0,
             updated_at = ?4
         WHERE id = ?1 AND keeper_path = ?2",
        params![id, expected_keeper, new_keeper, updated_at],
    )?;
    Ok(changed)
}

pub(super) fn delete_track_reference_on(conn: &Connection, id: &str) -> Result<usize> {
    let changed = conn.execute("DELETE FROM track_refs WHERE id = ?1", [id])?;
    Ok(changed)
}

pub(super) fn track_reference_row_by_virtual_path_on(
    conn: &Connection,
    path: &str,
) -> Result<Option<TrackReferenceRow>> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM track_refs WHERE virtual_path = ?1"),
            [path],
            raw_from_row,
        )
        .optional()?;
    raw.map(convert_raw).transpose()
}

pub(super) fn track_reference_row_by_id_on(
    conn: &Connection,
    id: &str,
) -> Result<Option<TrackReferenceRow>> {
    let raw = conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM track_refs WHERE id = ?1"),
            [id],
            raw_from_row,
        )
        .optional()?;
    raw.map(convert_raw).transpose()
}

/// Attaches projected `track_refs` state onto raw `tracks` rows using one
/// connection/query. Rows without a reference remain untouched.
pub(super) fn list_track_references_on(conn: &Connection) -> Result<Vec<TrackReferenceRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM track_refs ORDER BY id"))?;
    let rows = stmt.query_map([], raw_from_row)?;
    let mut output = Vec::new();
    for row in rows {
        output.push(convert_raw(row?)?);
    }
    Ok(output)
}

/// Resolves a virtual reference path to its keeper for vocal/lyrics etc.
/// Invalid references fail explicitly; collision rows leave the real physical
/// path as the authoritative track (physical file wins).
pub(super) fn resolve_reference_target_on(conn: &Connection, path: &str) -> Result<String> {
    let Some(row) = track_reference_row_by_virtual_path_on(conn, path)? else {
        return Ok(path.to_string());
    };
    if row.state == ReferenceState::Invalid
        && row.invalid_code.as_deref() == Some(crate::references::INVALID_VIRTUAL_COLLISION)
    {
        return Ok(path.to_string());
    }
    if row.state != ReferenceState::Active {
        let code = row.invalid_code.as_deref().unwrap_or("invalid_reference");
        let detail = row.invalid_detail.as_deref().unwrap_or("");
        return Err(Error::Other(format!(
            "专辑引用已失效（{code}）：{path}（{detail}）"
        )));
    }
    Ok(row.keeper_path)
}

pub(super) fn attach_track_references_on(conn: &Connection, tracks: &mut [Track]) -> Result<()> {
    if tracks.is_empty() {
        return Ok(());
    }
    let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM track_refs"))?;
    let rows = statement.query_map([], raw_from_row)?;
    let mut references = std::collections::HashMap::new();
    for row in rows {
        let row = convert_raw(row?)?;
        let active = row.state == ReferenceState::Active;
        let projected = TrackReference {
            id: row.id.clone(),
            state: row.state,
            keeper_path: active.then(|| row.keeper_path.clone()),
            invalid_code: row.invalid_code.clone(),
            invalid_detail: row.invalid_detail.clone(),
        };
        // A real file occupying a virtual path wins as a physical track; the
        // invalid collision reference row stays in track_refs for diagnostics
        // but is not attached to that physical Track row.
        if row.invalid_code.as_deref() == Some(crate::references::INVALID_VIRTUAL_COLLISION) {
            continue;
        }
        references.insert(row.virtual_path, projected);
    }
    for track in tracks {
        if let Some(reference) = references.get(&track.path) {
            track.reference = Some(reference.clone());
        }
    }
    Ok(())
}

impl Db {
    pub(crate) fn upsert_track_reference(&self, reference: &TrackReferenceRow) -> Result<()> {
        let conn = self.lock()?;
        upsert_track_reference_on(&conn, reference)
    }

    pub(crate) fn track_reference_by_virtual_path(
        &self,
        path: &str,
    ) -> Result<Option<TrackReferenceRow>> {
        let conn = self.lock()?;
        track_reference_row_by_virtual_path_on(&conn, path)
    }

    pub(crate) fn track_reference_by_id(&self, id: &str) -> Result<Option<TrackReferenceRow>> {
        let conn = self.lock()?;
        track_reference_row_by_id_on(&conn, id)
    }

    pub(crate) fn list_track_references(&self) -> Result<Vec<TrackReferenceRow>> {
        let conn = self.lock()?;
        list_track_references_on(&conn)
    }

    pub(crate) fn track_references_for_keeper(
        &self,
        keeper_path: &str,
    ) -> Result<Vec<TrackReferenceRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM track_refs WHERE keeper_path = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([keeper_path], raw_from_row)?;
        let mut output = Vec::new();
        for row in rows {
            output.push(convert_raw(row?)?);
        }
        Ok(output)
    }

    pub(crate) fn track_references_for_manifest(
        &self,
        album_manifest: &str,
    ) -> Result<Vec<TrackReferenceRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM track_refs WHERE album_manifest = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([album_manifest], raw_from_row)?;
        let mut output = Vec::new();
        for row in rows {
            output.push(convert_raw(row?)?);
        }
        Ok(output)
    }

    pub(crate) fn set_track_reference_state(
        &self,
        id: &str,
        state: ReferenceState,
        invalid_code: Option<&str>,
        invalid_detail: Option<&str>,
        checked_at: i64,
        updated_at: i64,
    ) -> Result<usize> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE track_refs
             SET state = ?2, invalid_code = ?3, invalid_detail = ?4,
                 checked_at = ?5, updated_at = ?6
             WHERE id = ?1",
            params![
                id,
                state.as_str(),
                invalid_code,
                invalid_detail,
                checked_at,
                updated_at,
            ],
        )?;
        Ok(changed)
    }

    pub(crate) fn delete_track_reference(&self, id: &str) -> Result<usize> {
        let conn = self.lock()?;
        let changed = conn.execute("DELETE FROM track_refs WHERE id = ?1", [id])?;
        Ok(changed)
    }

    /// Explicit reference removal: deletes the `track_refs` row and (unless a
    /// physical collision file occupies the path) the virtual `tracks` row,
    /// writing a sync tombstone and bumping revisions in one transaction.
    pub(crate) fn remove_reference_projection(
        &self,
        id: &str,
        virtual_path: &str,
        keep_physical_track: bool,
    ) -> Result<u64> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction()?;
        let revision = super::tracks::allocate_revision_pub(&tx)?;
        let deleted = delete_track_reference_on(&tx, id)?;
        if deleted != 1 {
            return Err(Error::Other(format!(
                "移除专辑引用失败：引用已不存在或已变化（{id}）"
            )));
        }
        if !keep_physical_track {
            // Virtual rows normally have no vocal row; remove any stale one
            // before deleting the track so the FK cannot block cleanup.
            tx.execute("DELETE FROM track_vocal WHERE path = ?1", [virtual_path])?;
            tx.execute("DELETE FROM tracks WHERE path = ?1", [virtual_path])?;
            tx.execute(
                "INSERT INTO library_deletions (path, revision) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET revision = excluded.revision",
                params![virtual_path, revision as i64],
            )?;
        }
        super::vocal::allocate_album_revision(&tx)?;
        tx.commit()?;
        Ok(revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;
    use crate::references::ReferenceIdentity;

    fn temp_db(name: &str) -> (Db, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "v1vid-db-refs-{name}-{}-{}.sqlite",
            std::process::id(),
            crate::metadata::util::now_secs()
        ));
        let _ = std::fs::remove_file(&path);
        (Db::open(&path).unwrap(), path)
    }

    fn row(path: &str, id: &str) -> TrackReferenceRow {
        TrackReferenceRow {
            id: id.into(),
            virtual_path: path.into(),
            album_manifest: "/music/Album/.v1vid-album-refs.bin".into(),
            album_dir: "/music/Album".into(),
            keeper_path: "/music/Other/track.flac".into(),
            keeper_size: 0,
            keeper_mtime: 0,
            identity: ReferenceIdentity::fingerprint([7u8; 32], 120_000),
            state: ReferenceState::Active,
            invalid_code: None,
            invalid_detail: None,
            checked_at: 1,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn migration_creates_track_refs_and_crud_round_trips() {
        let (db, path) = temp_db("crud");
        let virtual_track = Track {
            path: "/music/Album/track.flac".into(),
            title: "Song".into(),
            ..Track::default()
        };
        db.upsert_track(&virtual_track).unwrap();
        let reference = row(&virtual_track.path, "00112233445566778899aabbccddeeff");
        db.upsert_track_reference(&reference).unwrap();
        assert_eq!(
            db.track_reference_by_virtual_path(&virtual_track.path)
                .unwrap(),
            Some(reference.clone())
        );
        assert_eq!(
            db.track_reference_by_id(&reference.id).unwrap(),
            Some(reference.clone())
        );
        assert_eq!(db.list_track_references().unwrap(), vec![reference.clone()]);
        assert_eq!(
            db.track_references_for_keeper(&reference.keeper_path)
                .unwrap(),
            vec![reference.clone()]
        );
        assert_eq!(
            db.track_references_for_manifest(&reference.album_manifest)
                .unwrap(),
            vec![reference.clone()]
        );
        assert_eq!(
            db.set_track_reference_state(
                &reference.id,
                ReferenceState::Invalid,
                Some("keeper_missing"),
                Some("missing"),
                2,
                2,
            )
            .unwrap(),
            1
        );
        let changed = db.track_reference_by_id(&reference.id).unwrap().unwrap();
        assert_eq!(changed.state, ReferenceState::Invalid);
        assert_eq!(changed.invalid_code.as_deref(), Some("keeper_missing"));
        // Deleting the virtual track cascades to track_refs.
        db.remove_tracks_by_paths(std::slice::from_ref(&virtual_track.path))
            .unwrap();
        assert!(db.list_track_references().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn migration_creates_track_refs_for_existing_db_and_is_idempotent() {
        let path = std::env::temp_dir().join(format!(
            "v1vid-db-refs-migrate-{}-{}.sqlite",
            std::process::id(),
            crate::metadata::util::now_secs()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let db = Db::open(&path).unwrap();
            let conn = db.lock().unwrap();
            conn.execute("DROP TABLE track_refs", []).unwrap();
        }
        // Reopening an old database that predates track_refs recreates the
        // table/indexes, and a second open is a no-op.
        let db = Db::open(&path).unwrap();
        {
            let conn = db.lock().unwrap();
            let tables: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='track_refs'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(tables, 1);
            let indexes: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='index' AND name LIKE 'idx_track_refs_%'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(indexes, 3);
        }
        drop(db);
        let reopened = Db::open(&path).unwrap();
        assert!(reopened.list_track_references().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn duplicate_virtual_path_and_bad_identity_are_rejected() {
        let (db, path) = temp_db("constraints");
        for suffix in ["a", "b"] {
            db.upsert_track(&Track {
                path: format!("/music/Album/{suffix}.flac"),
                ..Track::default()
            })
            .unwrap();
        }
        let first = row("/music/Album/a.flac", "aaaa");
        db.upsert_track_reference(&first).unwrap();
        let duplicate = row("/music/Album/a.flac", "bbbb");
        assert!(db.upsert_track_reference(&duplicate).is_err());

        let mut bad = row("/music/Album/b.flac", "cccc");
        bad.identity.value = [0u8; 32];
        assert!(db.upsert_track_reference(&bad).is_err());
        assert_eq!(db.delete_track_reference(&first.id).unwrap(), 1);
        let _ = std::fs::remove_file(path);
    }
}
