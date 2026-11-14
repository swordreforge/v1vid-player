//! Cover extraction: embedded pictures, the on-disk cache, and sidecar files.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;

use lofty::picture::PictureType;
use lofty::tag::Tag;

use crate::paths;

pub(super) fn embedded_cover(tag: &Tag, audio_path: &Path) -> Option<String> {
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

pub(super) fn save_cover(data: &[u8], extension: &str, audio_path: &Path) -> Option<String> {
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

pub(super) fn cover_extension(mime: &str) -> Option<&'static str> {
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

pub(super) fn magic_extension(data: &[u8]) -> &'static str {
    if data.starts_with(&[0xFF, 0xD8]) {
        "jpg"
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else {
        "img"
    }
}

pub(super) fn sidecar_cover(audio_path: &Path) -> Option<String> {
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
