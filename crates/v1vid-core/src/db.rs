use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, Row};

use crate::error::{Error, Result};
use crate::model::Track;

mod organize;
mod playlists;
mod references;
mod schema;
mod settings;
pub(crate) mod slim;
mod tracks;
mod vocal;

pub(crate) use organize::{AlbumKeyDelete, AlbumKeyMove, OrganizeProbeRow, TrackPathMove};
pub(crate) use references::{ReferenceRelocate, TrackReferenceRow};
pub(crate) use tracks::{LibrarySyncData, ReferenceProjection};
pub(crate) use vocal::StoredAlbumVocal;

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.migrate()?;
        db.seed_default_playlist()?;
        Ok(db)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| Error::Other("database lock poisoned".into()))
    }

    /// Revision of data that affects `library.snapshot` rows. Loudness-only
    /// updates are excluded because those fields are not in the snapshot.
    ///
    /// This always reads the committed value from SQLite instead of keeping a
    /// second in-memory copy that can lag behind a commit.
    pub fn library_revision(&self) -> u64 {
        let Ok(conn) = self.lock() else {
            return 0;
        };
        read_library_revision(&conn).unwrap_or(0)
    }
}

pub(super) fn read_library_revision(conn: &Connection) -> Result<u64> {
    let revision: i64 = conn.query_row(
        "SELECT revision FROM library_state WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    Ok(revision.max(0) as u64)
}

fn row_to_track(row: &Row<'_>) -> rusqlite::Result<Track> {
    row_to_track_at(row, 0)
}

/// Reads a track whose columns start at `offset`, so queries that join other
/// columns in front of `TRACK_COLS` can reuse the same mapping.
fn row_to_track_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<Track> {
    Ok(Track {
        id: row.get(offset)?,
        path: row.get(offset + 1)?,
        title: row.get(offset + 2)?,
        artist: row.get(offset + 3)?,
        album: row.get(offset + 4)?,
        album_artist: row.get(offset + 5)?,
        track_no: row
            .get::<_, Option<i64>>(offset + 6)?
            .map(|value| value as u32),
        disc_no: row
            .get::<_, Option<i64>>(offset + 7)?
            .map(|value| value as u32),
        year: row
            .get::<_, Option<i64>>(offset + 8)?
            .map(|value| value as i32),
        genre: row.get(offset + 9)?,
        duration_ms: row.get::<_, i64>(offset + 10)?.max(0) as u64,
        bitrate: row
            .get::<_, Option<i64>>(offset + 11)?
            .map(|value| value as u32),
        sample_rate: row
            .get::<_, Option<i64>>(offset + 12)?
            .map(|value| value as u32),
        channels: row
            .get::<_, Option<i64>>(offset + 13)?
            .map(|value| value as u32),
        codec: row.get(offset + 14)?,
        cover_path: row.get(offset + 15)?,
        size: row.get::<_, i64>(offset + 16)?.max(0) as u64,
        mtime: row.get(offset + 17)?,
        replaygain_track_gain: row
            .get::<_, Option<f64>>(offset + 18)?
            .map(|value| value as f32),
        replaygain_track_peak: row
            .get::<_, Option<f64>>(offset + 19)?
            .map(|value| value as f32),
        replaygain_album_gain: row
            .get::<_, Option<f64>>(offset + 20)?
            .map(|value| value as f32),
        replaygain_album_peak: row
            .get::<_, Option<f64>>(offset + 21)?
            .map(|value| value as f32),
        lufs: row
            .get::<_, Option<f64>>(offset + 22)?
            .map(|value| value as f32),
        lufs_peak: row
            .get::<_, Option<f64>>(offset + 23)?
            .map(|value| value as f32),
        album_lufs: row
            .get::<_, Option<f64>>(offset + 24)?
            .map(|value| value as f32),
        album_lufs_peak: row
            .get::<_, Option<f64>>(offset + 25)?
            .map(|value| value as f32),
        media_path: row.get(offset + 26)?,
        reference: None,
        cue_start_ms: row
            .get::<_, Option<i64>>(offset + 27)?
            .map(|value| value.max(0) as u64),
        cue_end_ms: row
            .get::<_, Option<i64>>(offset + 28)?
            .map(|value| value.max(0) as u64),
    })
}

#[cfg(test)]
mod tests;
