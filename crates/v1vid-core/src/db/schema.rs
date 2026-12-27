//! Schema and migrations.

use std::collections::HashSet;

use rusqlite::Connection;

use crate::error::Result;

use crate::db::Db;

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
    media_path   TEXT,
    cue_start_ms INTEGER,
    cue_end_ms   INTEGER,
    library_rev  INTEGER NOT NULL DEFAULT 1,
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

CREATE TABLE IF NOT EXISTS library_state (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO library_state (id, revision) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS library_deletions (
    path     TEXT PRIMARY KEY,
    revision INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_library_deletions_revision
    ON library_deletions(revision);

CREATE TABLE IF NOT EXISTS track_vocal (
    path            TEXT PRIMARY KEY REFERENCES tracks(path) ON DELETE CASCADE,
    class           INTEGER NOT NULL,
    score           REAL,
    source          INTEGER NOT NULL,
    model_id        TEXT,
    analyzed_mtime  INTEGER,
    analyzed_size   INTEGER,
    revision        INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_track_vocal_revision
    ON track_vocal(revision);

CREATE TABLE IF NOT EXISTS vocal_state (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO vocal_state (id, revision) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS album_vocal (
    album_key         TEXT PRIMARY KEY,
    class             INTEGER NOT NULL,
    score             REAL,
    source            INTEGER NOT NULL,
    vocal_count       INTEGER NOT NULL DEFAULT 0,
    instrumental_count INTEGER NOT NULL DEFAULT 0,
    unknown_count     INTEGER NOT NULL DEFAULT 0,
    needs_review      INTEGER NOT NULL DEFAULT 0,
    reviewed          INTEGER NOT NULL DEFAULT 0,
    model_id          TEXT,
    stale             INTEGER NOT NULL DEFAULT 0,
    fingerprint       TEXT NOT NULL DEFAULT '',
    revision          INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_album_vocal_revision
    ON album_vocal(revision);

CREATE TABLE IF NOT EXISTS album_vocal_state (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO album_vocal_state (id, revision) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS organize_probe_cache (
    path     TEXT PRIMARY KEY,
    size     INTEGER NOT NULL,
    mtime    INTEGER NOT NULL,
    format   TEXT NOT NULL,
    readable INTEGER NOT NULL,
    album    TEXT
);

CREATE TABLE IF NOT EXISTS track_refs (
    id                 TEXT PRIMARY KEY,
    virtual_path       TEXT NOT NULL UNIQUE REFERENCES tracks(path) ON DELETE CASCADE,
    album_manifest     TEXT NOT NULL,
    album_dir          TEXT NOT NULL,
    keeper_path        TEXT NOT NULL,
    keeper_size        INTEGER NOT NULL DEFAULT 0,
    keeper_mtime       INTEGER NOT NULL DEFAULT 0,
    identity_kind      INTEGER NOT NULL,
    identity_algorithm INTEGER NOT NULL,
    identity_value     BLOB NOT NULL CHECK(length(identity_value) = 32),
    duration_ms        INTEGER NOT NULL,
    state              TEXT NOT NULL CHECK(state IN ('active', 'invalid')),
    invalid_code       TEXT,
    invalid_detail     TEXT,
    checked_at         INTEGER NOT NULL DEFAULT 0,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_track_refs_keeper ON track_refs(keeper_path);
CREATE INDEX IF NOT EXISTS idx_track_refs_manifest ON track_refs(album_manifest);
CREATE INDEX IF NOT EXISTS idx_track_refs_identity
    ON track_refs(identity_kind, identity_algorithm, identity_value, duration_ms);
"#;

impl Db {
    pub(super) fn migrate(&self) -> Result<()> {
        let conn = self.lock()?;

        // An earlier build created playlist_items with track_path/sort_order and
        // no path/position columns. Nothing reads that layout, so rebuild it.
        if table_columns(&conn, "playlist_items")?.contains("track_path") {
            conn.execute("DROP TABLE playlist_items", [])?;
        }

        conn.execute_batch(SCHEMA)?;

        // Gather the existing columns once instead of re-running
        // `PRAGMA table_info` for every migration below.
        let mut track_columns = table_columns(&conn, "tracks")?;
        let migrations = [
            ("cover_path", "TEXT"),
            ("rg_track_gain", "REAL"),
            ("rg_track_peak", "REAL"),
            ("rg_album_gain", "REAL"),
            ("rg_album_peak", "REAL"),
            ("lufs", "REAL"),
            ("lufs_peak", "REAL"),
            ("album_lufs", "REAL"),
            ("album_lufs_peak", "REAL"),
            // CUE virtual tracks: one row per span of a whole-file album.
            ("media_path", "TEXT"),
            ("cue_start_ms", "INTEGER"),
            ("cue_end_ms", "INTEGER"),
            // Incremental snapshot revision; old rows belong to revision 1.
            ("library_rev", "INTEGER NOT NULL DEFAULT 1"),
        ];
        for (column, kind) in migrations {
            if track_columns.insert(column.to_string()) {
                conn.execute(
                    &format!("ALTER TABLE tracks ADD COLUMN {column} {kind}"),
                    [],
                )?;
            }
        }
        let mut track_reference_columns = table_columns(&conn, "track_refs")?;
        for (column, kind) in [
            ("keeper_size", "INTEGER NOT NULL DEFAULT 0"),
            ("keeper_mtime", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            if track_reference_columns.insert(column.to_string()) {
                conn.execute(
                    &format!("ALTER TABLE track_refs ADD COLUMN {column} {kind}"),
                    [],
                )?;
            }
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_tracks_library_rev ON tracks(library_rev)",
            [],
        )?;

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

        crate::db::playlists::dedupe_playlist_variants(&conn)?;
        Ok(())
    }
}

/// Column names of `table` from `PRAGMA table_info`. `table` is always one of
/// the fixed schema names passed by the migration caller.
fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut columns = HashSet::new();
    for name in stmt.query_map([], |row| row.get::<_, String>(1))? {
        columns.insert(name?);
    }
    Ok(columns)
}
