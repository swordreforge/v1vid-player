use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, Row};

use crate::error::{Error, Result};
use crate::model::Track;

mod playlists;
mod schema;
mod settings;
mod tracks;

pub struct Db {
    conn: Mutex<Connection>,
    /// Monotonic counter for rows/fields that affect library snapshots.
    /// Engine caches can invalidate without hashing the whole table.
    library_revision: AtomicU64,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let db = Self {
            conn: Mutex::new(conn),
            library_revision: AtomicU64::new(1),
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
    pub fn library_revision(&self) -> u64 {
        self.library_revision.load(Ordering::Relaxed)
    }

    pub(super) fn bump_library_revision(&self) {
        self.library_revision.fetch_add(1, Ordering::Relaxed);
    }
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
        cue_start_ms: row
            .get::<_, Option<i64>>(offset + 27)?
            .map(|value| value.max(0) as u64),
        cue_end_ms: row
            .get::<_, Option<i64>>(offset + 28)?
            .map(|value| value.max(0) as u64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn open_temp(name: &str) -> (Db, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("v1vid-db-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        (Db::open(&path).unwrap(), path)
    }

    fn sample_track(path: &str) -> Track {
        Track {
            path: path.into(),
            title: format!("title of {path}"),
            ..Track::default()
        }
    }

    /// A root is matched by path component: `/music` must not swallow
    /// `/music2`, and a Windows root keeps its backslashes when compared.
    #[test]
    fn search_matches_file_names_and_cue_media_paths() {
        let (db, path) = open_temp("search-path");

        db.upsert_track(&Track {
            path: "/music/老鹰乐队 - Hotel California.flac".into(),
            title: "Hotel California".into(),
            artist: "Eagles".into(),
            ..Track::default()
        })
        .unwrap();
        db.upsert_track(&Track {
            path: "/music/album.wv#cue2".into(),
            media_path: Some("/music/老鹰 - 专辑.wv".into()),
            title: "Track 2".into(),
            ..Track::default()
        })
        .unwrap();

        assert_eq!(db.search("老鹰").unwrap().len(), 2);
        assert_eq!(db.search("Hotel").unwrap().len(), 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn paths_under_root_compares_components() {
        let (db, path) = open_temp("root-scope");
        let root = std::env::temp_dir().join(format!("v1vid-root-{}", std::process::id()));
        let sibling = std::env::temp_dir().join(format!("v1vid-root-{}-2", std::process::id()));

        let inside = root.join("a.mp3").to_string_lossy().into_owned();
        let outside = sibling.join("b.mp3").to_string_lossy().into_owned();
        db.upsert_track(&sample_track(&inside)).unwrap();
        db.upsert_track(&sample_track(&outside)).unwrap();

        let paths: Vec<String> = db
            .paths_under_root(&root)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, vec![inside]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn paths_under_root_range_stays_component_scoped() {
        let (db, path) = open_temp("root-range");
        let root = std::env::temp_dir().join(format!("v1vid-range-{}", std::process::id()));
        let sibling = std::env::temp_dir().join(format!("v1vid-range-{}-2", std::process::id()));
        let inside_a = root
            .join("album")
            .join("a.flac")
            .to_string_lossy()
            .into_owned();
        let inside_b = root.join("b.flac").to_string_lossy().into_owned();
        let outside = sibling.join("c.flac").to_string_lossy().into_owned();

        for track_path in [&inside_a, &inside_b, &outside] {
            db.upsert_track(&sample_track(track_path)).unwrap();
        }

        let trailing =
            std::path::PathBuf::from(format!("{}{}", root.display(), std::path::MAIN_SEPARATOR));
        for query_root in [&root, &trailing] {
            let mut paths: Vec<String> = db
                .paths_under_root(query_root)
                .unwrap()
                .into_iter()
                .map(|(track_path, _)| track_path)
                .collect();
            paths.sort();
            let mut expected = vec![inside_a.clone(), inside_b.clone()];
            expected.sort();
            assert_eq!(paths, expected);
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn library_snapshot_is_built_directly_and_revision_tracks_mutations() {
        use crate::api::dto::LibrarySnapshot;

        let (db, path) = open_temp("snapshot-revision");
        let initial = db.library_revision();
        let first = Track {
            id: 0,
            path: "/music/a.flac".into(),
            title: "A".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: Some("Album Artist".into()),
            track_no: Some(2),
            disc_no: Some(1),
            duration_ms: 123_000,
            bitrate: Some(950),
            sample_rate: Some(44_100),
            channels: Some(2),
            codec: Some("Flac".into()),
            cover_path: Some("/covers/a.jpg".into()),
            size: 456,
            media_path: Some("/music/album.wv".into()),
            ..Track::default()
        };
        db.upsert_track(&first).unwrap();
        let after_single = db.library_revision();
        assert!(after_single > initial);

        let batch = vec![sample_track("/music/b.flac"), sample_track("/music/c.flac")];
        db.upsert_tracks(&batch).unwrap();
        let after_batch = db.library_revision();
        assert!(after_batch > after_single);

        let snapshot = db.library_snapshot().unwrap();
        let expected = LibrarySnapshot::from_tracks(db.list_tracks().unwrap());
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );

        db.remove_track_by_path("/music/a.flac").unwrap();
        let after_single_remove = db.library_revision();
        assert!(after_single_remove > after_batch);

        db.remove_tracks_by_paths(&["/music/b.flac".into(), "/music/c.flac".into()])
            .unwrap();
        assert!(db.library_revision() > after_single_remove);
        assert!(db.library_snapshot().unwrap().tracks.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn batch_upsert_writes_every_track_in_one_go() {
        let (db, path) = open_temp("batch-upsert");
        let tracks: Vec<Track> = (0..300)
            .map(|index| sample_track(&format!("/music/{index}.flac")))
            .collect();

        let failures = db.upsert_tracks(&tracks).unwrap();
        assert!(failures.is_empty());
        assert_eq!(db.list_tracks().unwrap().len(), 300);

        // A second batch updates the same rows instead of duplicating them.
        let failures = db.upsert_tracks(&tracks).unwrap();
        assert!(failures.is_empty());
        assert_eq!(db.list_tracks().unwrap().len(), 300);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_song_appears_once_per_playlist() {
        let (db, file) = open_temp("dedupe");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        let id = db.create_playlist("一次").unwrap();

        assert!(db.append_playlist_item(id, "/music/a.flac").unwrap());
        assert!(!db.append_playlist_item(id, "/music/a.flac").unwrap());
        assert_eq!(db.playlist_items(id).unwrap().len(), 1);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn set_items_collapses_duplicate_paths() {
        let (db, file) = open_temp("set-dedupe");
        let id = db.create_playlist("压缩").unwrap();

        db.set_playlist_items(
            id,
            &[
                "/music/a.flac".into(),
                "/music/b.flac".into(),
                "/music/a.flac".into(),
            ],
        )
        .unwrap();

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/a.flac", "/music/b.flac"]);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn removing_one_item_keeps_the_rest() {
        let (db, file) = open_temp("remove-one");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        db.upsert_track(&sample_track("/music/b.flac")).unwrap();
        let id = db.create_playlist("移除").unwrap();
        db.append_playlist_item(id, "/music/a.flac").unwrap();
        db.append_playlist_item(id, "/music/b.flac").unwrap();

        assert!(db.remove_playlist_item(id, "/music/a.flac").unwrap());
        assert!(!db.remove_playlist_item(id, "/music/a.flac").unwrap());

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/b.flac"]);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn playlist_items_keep_order_and_missing_entries() {
        let (db, file) = open_temp("order");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        db.upsert_track(&sample_track("/music/c.flac")).unwrap();

        let id = db.create_playlist("夜路").unwrap();
        db.set_playlist_items(
            id,
            &[
                "/music/c.flac".into(),
                "/music/missing.flac".into(),
                "/music/a.flac".into(),
            ],
        )
        .unwrap();

        let items = db.playlist_items(id).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            ["/music/c.flac", "/music/missing.flac", "/music/a.flac"]
        );
        assert!(items[0].1.is_some());
        assert!(items[1].1.is_none());
        assert_eq!(items[2].1.as_ref().unwrap().title, "title of /music/a.flac");

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn set_items_replaces_previous_contents() {
        let (db, file) = open_temp("replace");
        let id = db.create_playlist("旧").unwrap();
        db.set_playlist_items(id, &["/a".into(), "/b".into()])
            .unwrap();
        db.set_playlist_items(id, &["/c".into()]).unwrap();

        let items = db.playlist_items(id).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, "/c");

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn deleting_playlist_removes_its_items_only() {
        let (db, file) = open_temp("cascade");
        let keep = db.create_playlist("保留").unwrap();
        let drop = db.create_playlist("删除").unwrap();
        db.set_playlist_items(keep, &["/a".into()]).unwrap();
        db.set_playlist_items(drop, &["/b".into(), "/c".into()])
            .unwrap();

        assert!(db.delete_playlist(drop).unwrap());
        assert!(db.playlist_items(drop).unwrap().is_empty());
        assert_eq!(db.playlist_items(keep).unwrap().len(), 1);

        let kept: Vec<(String, usize)> = db
            .list_playlists()
            .unwrap()
            .into_iter()
            .filter(|(id, _, _)| *id == keep || *id == drop)
            .map(|(_, name, count)| (name, count))
            .collect();
        assert_eq!(kept, [("保留".to_string(), 1)]);

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn favorites_is_seeded_once_and_stays_deleted() {
        let (db, file) = open_temp("favorites");
        let names: Vec<String> = db
            .list_playlists()
            .unwrap()
            .into_iter()
            .map(|(_, name, _)| name)
            .collect();
        assert_eq!(names, ["我的喜欢"]);

        let id = db.list_playlists().unwrap()[0].0;
        db.delete_playlist(id).unwrap();
        drop(db);

        let reopened = Db::open(&file).unwrap();
        assert!(reopened.list_playlists().unwrap().is_empty());

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn legacy_playlist_items_table_is_rebuilt_on_open() {
        let path = std::env::temp_dir().join(format!("v1vid-db-legacy-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE playlists (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
                     created_at INTEGER NOT NULL DEFAULT (unixepoch()));
                 CREATE TABLE playlist_items (playlist_id INTEGER NOT NULL,
                     track_path TEXT NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0,
                     PRIMARY KEY (playlist_id, track_path));",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        let id = db.create_playlist("新").unwrap();
        db.append_playlist_item(id, "/music/a.flac").unwrap();

        let lists = db.list_playlists().unwrap();
        assert!(
            lists
                .iter()
                .any(|(list_id, name, count)| { *list_id == id && name == "新" && *count == 1 })
        );

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn append_reports_whether_the_song_was_new() {
        let (db, file) = open_temp("append");
        db.upsert_track(&sample_track("/music/a.flac")).unwrap();
        db.upsert_track(&sample_track("/music/b.flac")).unwrap();
        let id = db.create_playlist("夜路").unwrap();

        assert!(db.append_playlist_item(id, "/music/a.flac").unwrap());
        assert!(db.append_playlist_item(id, "/music/b.flac").unwrap());
        // Re-adding an existing song is a no-op rather than a duplicate row.
        assert!(!db.append_playlist_item(id, "/music/a.flac").unwrap());

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/a.flac", "/music/b.flac"]);

        let _ = std::fs::remove_file(file);
    }

    fn variant_track(
        path: &str,
        title: &str,
        codec: &str,
        bitrate: u32,
        sample_rate: u32,
    ) -> Track {
        Track {
            path: path.into(),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            codec: Some(codec.into()),
            bitrate: Some(bitrate),
            sample_rate: Some(sample_rate),
            ..Track::default()
        }
    }

    #[test]
    fn appending_another_variant_replaces_in_place() {
        let (db, file) = open_temp("variant-replace");
        db.upsert_track(&variant_track(
            "/music/song.mp3",
            "Song",
            "Mpeg",
            320_000,
            44_100,
        ))
        .unwrap();
        db.upsert_track(&variant_track(
            "/music/song.flac",
            "Song",
            "Flac",
            950_000,
            44_100,
        ))
        .unwrap();
        db.upsert_track(&variant_track(
            "/music/other.flac",
            "Other",
            "Flac",
            900_000,
            44_100,
        ))
        .unwrap();
        let id = db.create_playlist("变体").unwrap();

        assert!(db.append_playlist_item(id, "/music/song.flac").unwrap());
        assert!(db.append_playlist_item(id, "/music/other.flac").unwrap());
        assert!(db.append_playlist_item(id, "/music/song.mp3").unwrap());

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/song.mp3", "/music/other.flac"]);

        assert!(db.append_playlist_item(id, "/music/song.flac").unwrap());
        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/song.flac", "/music/other.flac"]);

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn set_items_collapses_variants_in_place() {
        let (db, file) = open_temp("variant-set");
        db.upsert_track(&variant_track(
            "/music/song.flac",
            "Song",
            "Flac",
            950_000,
            44_100,
        ))
        .unwrap();
        db.upsert_track(&variant_track(
            "/music/song.mp3",
            "Song",
            "Mpeg",
            320_000,
            44_100,
        ))
        .unwrap();
        db.upsert_track(&variant_track(
            "/music/other.flac",
            "Other",
            "Flac",
            900_000,
            44_100,
        ))
        .unwrap();
        let id = db.create_playlist("压缩变体").unwrap();

        db.set_playlist_items(
            id,
            &[
                "/music/song.flac".into(),
                "/music/other.flac".into(),
                "/music/song.mp3".into(),
            ],
        )
        .unwrap();

        let paths: Vec<String> = db
            .playlist_items(id)
            .unwrap()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, ["/music/song.mp3", "/music/other.flac"]);

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn reopening_cleans_duplicate_variants_in_stored_playlists() {
        let (db, file) = open_temp("variant-cleanup");
        db.upsert_track(&variant_track(
            "/music/song.mp3",
            "Song",
            "Mpeg",
            320_000,
            44_100,
        ))
        .unwrap();
        db.upsert_track(&variant_track(
            "/music/song.flac",
            "Song",
            "Flac",
            950_000,
            44_100,
        ))
        .unwrap();
        let id = db.create_playlist("旧歌单").unwrap();
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, 0, ?2)",
                params![id, "/music/song.mp3"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, 1, ?2)",
                params![id, "/music/song.flac"],
            )
            .unwrap();
        }
        drop(db);

        let reopened = Db::open(&file).unwrap();
        let items = reopened.playlist_items(id).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, "/music/song.flac");
        let list = reopened
            .list_playlists()
            .unwrap()
            .into_iter()
            .find(|(list_id, _, _)| *list_id == id)
            .unwrap();
        assert_eq!(list.2, 1);

        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn reading_legacy_duplicates_keeps_the_best_variant() {
        let (db, file) = open_temp("variant-legacy");
        db.upsert_track(&variant_track(
            "/music/song.mp3",
            "Song",
            "Mpeg",
            320_000,
            44_100,
        ))
        .unwrap();
        db.upsert_track(&variant_track(
            "/music/song.flac",
            "Song",
            "Flac",
            950_000,
            44_100,
        ))
        .unwrap();
        let id = db.create_playlist("旧变体").unwrap();
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, 0, ?2)",
                params![id, "/music/song.mp3"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO playlist_items (playlist_id, position, path) VALUES (?1, 1, ?2)",
                params![id, "/music/song.flac"],
            )
            .unwrap();
        }

        let items = db.playlist_items(id).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, "/music/song.flac");

        let _ = std::fs::remove_file(file);
    }
    #[test]
    fn batch_lookups_return_present_tracks_and_group_cue_spans() {
        let (db, file) = open_temp("batch-tracks");
        db.upsert_track(&sample_track("/music/one.flac")).unwrap();
        for (no, suffix) in [(2, "cue2"), (1, "cue1")] {
            db.upsert_track(&Track {
                path: format!("/music/album.wv#{suffix}"),
                media_path: Some("/music/album.wv".into()),
                track_no: Some(no),
                ..Track::default()
            })
            .unwrap();
        }

        let found = db
            .tracks_by_paths(&[
                "/music/one.flac".to_string(),
                "/music/missing.flac".to_string(),
            ])
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found["/music/one.flac"].path, "/music/one.flac");

        let spans = db
            .spans_for_media_many(&[
                "/music/album.wv".to_string(),
                "/music/album.wv".to_string(),
                "/music/other.wv".to_string(),
            ])
            .unwrap();
        let album = &spans["/music/album.wv"];
        assert_eq!(album.len(), 2);
        assert_eq!(album[0].path, "/music/album.wv#cue1");
        assert_eq!(album[1].path, "/music/album.wv#cue2");
        assert!(!spans.contains_key("/music/other.wv"));

        let _ = std::fs::remove_file(file);
    }
}
