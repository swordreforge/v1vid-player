//! Schema and migrations.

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
"#;

impl Db {
    pub(super) fn migrate(&self) -> Result<()> {
        let conn = self.lock()?;

        // An earlier build created playlist_items with track_path/sort_order and
        // no path/position columns. Nothing reads that layout, so rebuild it.
        let has_legacy_items = {
            let mut stmt = conn.prepare("PRAGMA table_info(playlist_items)")?;
            stmt.query_map([], |row| row.get::<_, String>(1))?
                .flatten()
                .any(|name| name == "track_path")
        };
        if has_legacy_items {
            conn.execute("DROP TABLE playlist_items", [])?;
        }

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

        // CUE virtual tracks: one row per span of a whole-file album.
        for (column, kind) in [
            ("media_path", "TEXT"),
            ("cue_start_ms", "INTEGER"),
            ("cue_end_ms", "INTEGER"),
        ] {
            let exists = {
                let mut stmt = conn.prepare("PRAGMA table_info(tracks)")?;
                stmt.query_map([], |row| row.get::<_, String>(1))?
                    .flatten()
                    .any(|name| name == column)
            };

            if !exists {
                conn.execute(
                    &format!("ALTER TABLE tracks ADD COLUMN {column} {kind}"),
                    [],
                )?;
            }
        }

        crate::db::playlists::dedupe_playlist_variants(&conn)?;
        Ok(())
    }
}
