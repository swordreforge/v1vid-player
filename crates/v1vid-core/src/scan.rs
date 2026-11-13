use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use id3::TagLike;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};
use serde::Serialize;
use walkdir::WalkDir;

use crate::db::Db;
use crate::dsd;
use crate::error::Result;
use crate::model::Track;
use crate::paths;
use crate::replaygain::{parse_gain_db, parse_peak};

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanReport {
    pub scanned: u64,
    pub indexed: u64,
    pub errors: u64,
    pub removed: u64,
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
            | Some("dsf")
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

        report.removed += remove_missing(root, db)?;
    }

    Ok(report)
}

fn remove_missing(root: &Path, db: &Db) -> Result<u64> {
    let mut removed = 0;

    for path in db.paths_under_root(root)? {
        if Path::new(&path).exists() {
            continue;
        }

        if db.remove_track_by_path(&path)? {
            removed += 1;
        }
    }

    Ok(removed)
}

pub fn read_track(path: &Path) -> Option<Track> {
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dsf"))
    {
        return read_dsf_track(path);
    }

    let metadata = std::fs::metadata(path).ok()?;

    let tagged = read_tagged(path)?;
    let properties = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let id3_tag = tag.is_none().then(|| read_raw_id3(path)).flatten();

    let fallback_title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let title = tag
        .and_then(|tag| tag.title().map(|value| value.to_string()))
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.title())
                .map(str::to_string)
        })
        .unwrap_or_else(|| fallback_title.clone());
    let artist = tag
        .and_then(|tag| tag.artist().map(|value| value.to_string()))
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.artist())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let album = tag
        .and_then(|tag| tag.album().map(|value| value.to_string()))
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.album())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let album_artist = tag
        .and_then(|tag| tag.get_string(ItemKey::AlbumArtist))
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty());
    let genre = tag
        .and_then(|tag| tag.genre().map(|value| value.to_string()))
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            id3_tag
                .as_ref()
                .and_then(|tag| tag.genre())
                .map(str::to_string)
        });
    let track_no = tag
        .and_then(|tag| tag.track())
        .or_else(|| id3_tag.as_ref().and_then(|tag| tag.track()));
    let disc_no = tag
        .and_then(|tag| tag.disk())
        .or_else(|| id3_tag.as_ref().and_then(|tag| tag.disc()));
    let year = tag
        .and_then(|tag| tag.date())
        .map(|date| date.year as i32)
        .or_else(|| id3_tag.as_ref().and_then(|tag| tag.year()));
    let cover_path = tag
        .and_then(|tag| embedded_cover(tag, path))
        .or_else(|| sidecar_cover(path));
    let replaygain_track_gain = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainTrackGain))
        .and_then(parse_gain_db);
    let replaygain_track_peak = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainTrackPeak))
        .and_then(parse_peak);
    let replaygain_album_gain = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainAlbumGain))
        .and_then(parse_gain_db);
    let replaygain_album_peak = tag
        .and_then(|tag| tag.get_string(ItemKey::ReplayGainAlbumPeak))
        .and_then(parse_peak);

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
        replaygain_track_gain,
        replaygain_track_peak,
        replaygain_album_gain,
        replaygain_album_peak,
        lufs: None,
        lufs_peak: None,
        album_lufs: None,
        album_lufs_peak: None,
    })
}

fn read_tagged(path: &Path) -> Option<lofty::file::TaggedFile> {
    if let Ok(tagged) = lofty::read_from_path(path) {
        return Some(tagged);
    }

    // `Strict` skips lofty's second ID3v2 junk-window scan. That scan re-finds
    // a tag we already know sits at offset 0 and emits a bogus warning for
    // every MP3 in this library.
    let without_tags = ParseOptions::new()
        .read_tags(false)
        .parsing_mode(ParsingMode::Strict);

    Probe::open(path)
        .and_then(|probe| probe.options(without_tags).read())
        .ok()
}

fn read_raw_id3(path: &Path) -> Option<id3::Tag> {
    id3::Tag::read_from_path(path).ok()
}

fn read_dsf_track(path: &Path) -> Option<Track> {
    let header = dsd::DsfHeader::read(path).ok()?;
    let metadata = std::fs::metadata(path).ok()?;
    let tag = read_dsf_tag(path, header.metadata_offset);

    let fallback_title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Unknown")
        .to_string();

    let title = tag
        .as_ref()
        .and_then(|tag| tag.title())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or(fallback_title);
    let artist = tag
        .as_ref()
        .and_then(|tag| tag.artist())
        .unwrap_or_default()
        .to_string();
    let album = tag
        .as_ref()
        .and_then(|tag| tag.album())
        .unwrap_or_default()
        .to_string();
    let album_artist = tag
        .as_ref()
        .and_then(|tag| tag.album_artist())
        .map(str::to_string);
    let track_no = tag.as_ref().and_then(|tag| tag.track());
    let disc_no = tag.as_ref().and_then(|tag| tag.disc());
    let year = tag.as_ref().and_then(|tag| tag.year());
    let genre = tag.as_ref().and_then(|tag| tag.genre()).map(str::to_string);

    let cover_path = tag
        .as_ref()
        .and_then(|tag| dsf_cover(tag, path))
        .or_else(|| sidecar_cover(path));
    let replaygain_track_gain = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_TRACK_GAIN"));
    let replaygain_track_peak = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_TRACK_PEAK"));
    let replaygain_album_gain = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_ALBUM_GAIN"));
    let replaygain_album_peak = tag
        .as_ref()
        .and_then(|tag| dsf_replaygain(tag, "REPLAYGAIN_ALBUM_PEAK"));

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
        duration_ms: header.duration_ms(),
        bitrate: Some(header.sample_rate / 1000 * header.channels as u32),
        sample_rate: Some(header.sample_rate),
        channels: Some(header.channels as u32),
        codec: Some("DSD".to_string()),
        cover_path,
        size: metadata.len(),
        mtime,
        replaygain_track_gain,
        replaygain_track_peak,
        replaygain_album_gain,
        replaygain_album_peak,
        lufs: None,
        lufs_peak: None,
        album_lufs: None,
        album_lufs_peak: None,
    })
}

fn read_dsf_tag(path: &Path, offset: u64) -> Option<id3::Tag> {
    if offset == 0 {
        return None;
    }

    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    id3::Tag::read_from2(&mut file).ok()
}

fn dsf_replaygain(tag: &id3::Tag, description: &str) -> Option<f32> {
    tag.frames().find_map(|frame| {
        let id3::frame::Content::ExtendedText(text) = frame.content() else {
            return None;
        };
        if !text.description.eq_ignore_ascii_case(description) {
            return None;
        }
        parse_gain_db(&text.value)
    })
}

fn dsf_cover(tag: &id3::Tag, audio_path: &Path) -> Option<String> {
    let mut pictures = tag.pictures();
    let picture = pictures
        .find(|picture| picture.picture_type == id3::frame::PictureType::CoverFront)
        .or_else(|| tag.pictures().next())?;

    let extension =
        cover_extension(&picture.mime_type).unwrap_or_else(|| magic_extension(&picture.data));

    save_cover(&picture.data, extension, audio_path)
}

fn embedded_cover(tag: &Tag, audio_path: &Path) -> Option<String> {
    let pictures = tag.pictures();
    let picture = pictures
        .iter()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures.first())?;

    let extension = picture
        .mime_type()
        .and_then(|mime| mime.ext())
        .unwrap_or_else(|| magic_extension(picture.data()));

    save_cover(picture.data(), extension, audio_path)
}

fn save_cover(data: &[u8], extension: &str, audio_path: &Path) -> Option<String> {
    if data.is_empty() {
        return None;
    }

    let mut hasher = DefaultHasher::new();
    audio_path.hash(&mut hasher);
    data.hash(&mut hasher);

    let directory = paths::cover_cache_dir();
    std::fs::create_dir_all(&directory).ok()?;
    let file = directory.join(format!("{:016x}.{extension}", hasher.finish()));

    let needs_write = std::fs::metadata(&file)
        .map(|metadata| metadata.len() as usize != data.len())
        .unwrap_or(true);

    if needs_write {
        std::fs::write(&file, data).ok()?;
    }

    Some(file.to_string_lossy().into_owned())
}

fn cover_extension(mime: &str) -> Option<&'static str> {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/bmp" => Some("bmp"),
        "image/tiff" => Some("tif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

fn magic_extension(data: &[u8]) -> &'static str {
    if data.starts_with(&[0xFF, 0xD8]) {
        "jpg"
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else {
        "img"
    }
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

    #[test]
    fn removes_missing_tracks_but_keeps_present_ones() {
        let directory = std::env::temp_dir().join(format!("v1vid-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();

        let db = Db::open(&directory.join("library.db")).unwrap();
        let present = directory.join("present.mp3");
        let gone = directory.join("gone.mp3");
        std::fs::write(&present, b"audio").unwrap();

        db.upsert_track(&Track {
            path: present.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();
        db.upsert_track(&Track {
            path: gone.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();

        assert_eq!(remove_missing(&directory, &db).unwrap(), 1);
        assert!(
            db.get_track_by_path(&present.to_string_lossy())
                .unwrap()
                .is_some()
        );
        assert!(
            db.get_track_by_path(&gone.to_string_lossy())
                .unwrap()
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn ignores_tracks_outside_the_root() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-prune-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("root")).unwrap();
        std::fs::create_dir_all(directory.join("other")).unwrap();

        let db = Db::open(&directory.join("library.db")).unwrap();
        let outside = directory.join("other/elsewhere.mp3");

        db.upsert_track(&Track {
            path: outside.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();

        assert_eq!(remove_missing(&directory.join("root"), &db).unwrap(), 0);
        assert!(
            db.get_track_by_path(&outside.to_string_lossy())
                .unwrap()
                .is_some()
        );

        let _ = std::fs::remove_dir_all(&directory);
    }
}
