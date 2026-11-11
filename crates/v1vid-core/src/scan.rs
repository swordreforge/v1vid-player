use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey};
use serde::Serialize;
use walkdir::WalkDir;

use crate::db::Db;
use crate::error::Result;
use crate::model::Track;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanReport {
    pub scanned: u64,
    pub indexed: u64,
    pub errors: u64,
}

pub fn is_audio(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase());
    matches!(
        extension.as_deref(),
        Some("mp3")
            | Some("flac")
            | Some("m4a")
            | Some("mp4")
            | Some("aac")
            | Some("ogg")
            | Some("oga")
            | Some("opus")
            | Some("wav")
            | Some("aif")
            | Some("aiff")
    )
}

pub fn scan_roots(roots: &[PathBuf], db: &Db) -> Result<ScanReport> {
    let mut report = ScanReport::default();

    for root in roots {
        if !root.exists() {
            continue;
        }

        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(|entry| entry.ok())
        {
            if !entry.file_type().is_file() || !is_audio(entry.path()) {
                continue;
            }

            report.scanned += 1;

            match read_track(entry.path()) {
                Some(track) => match db.upsert_track(&track) {
                    Ok(_) => report.indexed += 1,
                    Err(error) => {
                        report.errors += 1;
                        tracing::warn!("index {}: {error}", entry.path().display());
                    }
                },
                None => report.errors += 1,
            }
        }
    }

    Ok(report)
}

pub fn read_track(path: &Path) -> Option<Track> {
    let metadata = std::fs::metadata(path).ok()?;
    let tagged = lofty::read_from_path(path).ok()?;
    let properties = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());

    let fallback_title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let title = tag
        .and_then(|tag| tag.title().map(|value| value.to_string()))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| fallback_title.clone());
    let artist = tag
        .and_then(|tag| tag.artist().map(|value| value.to_string()))
        .unwrap_or_default();
    let album = tag
        .and_then(|tag| tag.album().map(|value| value.to_string()))
        .unwrap_or_default();
    let album_artist = tag
        .and_then(|tag| tag.get_string(ItemKey::AlbumArtist))
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty());
    let genre = tag
        .and_then(|tag| tag.genre().map(|value| value.to_string()))
        .filter(|value| !value.trim().is_empty());
    let track_no = tag.and_then(|tag| tag.track());
    let disc_no = tag.and_then(|tag| tag.disk());
    let year = tag.and_then(|tag| tag.date()).map(|date| date.year as i32);

    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);

    Some(Track {
        id: 0,
        path: path.to_string_lossy().to_string(),
        title,
        artist,
        album,
        album_artist,
        track_no,
        disc_no,
        year,
        genre,
        duration_ms: properties.duration().as_millis() as u64,
        bitrate: properties.audio_bitrate(),
        sample_rate: properties.sample_rate(),
        channels: properties.channels().map(|value| value as u32),
        codec: Some(format!("{:?}", tagged.file_type())),
        size: metadata.len(),
        mtime,
    })
}
