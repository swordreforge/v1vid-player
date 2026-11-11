use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::{Accessor, ItemKey, Tag};
use serde::Serialize;
use walkdir::WalkDir;

use crate::db::Db;
use crate::error::Result;
use crate::model::Track;
use crate::paths;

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
    let cover_path = tag
        .and_then(|tag| embedded_cover(tag, path))
        .or_else(|| sidecar_cover(path));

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
        cover_path,
        size: metadata.len(),
        mtime,
    })
}

fn embedded_cover(tag: &Tag, audio_path: &Path) -> Option<String> {
    let pictures = tag.pictures();
    let picture = pictures
        .iter()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures.first())?;

    if picture.data().is_empty() {
        return None;
    }

    let extension = picture
        .mime_type()
        .and_then(|mime| mime.ext())
        .unwrap_or_else(|| {
            if picture.data().starts_with(&[0xFF, 0xD8]) {
                "jpg"
            } else if picture.data().starts_with(b"\x89PNG\r\n\x1a\n") {
                "png"
            } else {
                "img"
            }
        });

    let mut hasher = DefaultHasher::new();
    audio_path.hash(&mut hasher);
    picture.data().hash(&mut hasher);

    let directory = paths::cover_cache_dir();
    std::fs::create_dir_all(&directory).ok()?;
    let file = directory.join(format!("{:016x}.{extension}", hasher.finish()));

    let needs_write = std::fs::metadata(&file)
        .map(|metadata| metadata.len() as usize != picture.data().len())
        .unwrap_or(true);

    if needs_write {
        std::fs::write(&file, picture.data()).ok()?;
    }

    Some(file.to_string_lossy().into_owned())
}

fn sidecar_cover(audio_path: &Path) -> Option<String> {
    let directory = audio_path.parent()?;
    let mut best: Option<(u8, String)> = None;
    let mut images = Vec::new();

    for entry in std::fs::read_dir(directory).ok()?.flatten() {
        if !entry
            .file_type()
            .map(|file_type| file_type.is_file())
            .unwrap_or(false)
        {
            continue;
        }

        let path = entry.path();
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        if !matches!(
            extension.as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif" | "tif" | "tiff"
        ) {
            continue;
        }

        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        let priority = match stem.as_str() {
            "cover" => 0,
            "folder" => 1,
            "front" => 2,
            "album" => 3,
            "albumart" | "album_art" => 4,
            "artwork" => 5,
            "封面" | "专辑封面" => 6,
            _ => 7,
        };

        let value = path.to_string_lossy().into_owned();

        if priority == 7 {
            images.push(value);
            continue;
        }

        if best
            .as_ref()
            .map(|(best_priority, _)| priority < *best_priority)
            .unwrap_or(true)
        {
            best = Some((priority, value));
        }
    }

    best.map(|(_, path)| path).or_else(|| {
        if images.len() == 1 {
            images.pop()
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_common_sidecar_cover() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-cover-sidecar-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();

        let audio = directory.join("track.mp3");
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(directory.join("cover.jpg"), b"image").unwrap();

        let cover = sidecar_cover(&audio).expect("sidecar cover");
        assert!(cover.ends_with("cover.jpg"));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn finds_single_generic_image() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-cover-generic-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();

        let audio = directory.join("track.mp3");
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(directory.join("art.png"), b"image").unwrap();

        let cover = sidecar_cover(&audio).expect("generic image");
        assert!(cover.ends_with("art.png"));

        let _ = std::fs::remove_dir_all(&directory);
    }
}
