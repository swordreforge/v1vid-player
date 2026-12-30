//! Cover extraction: embedded pictures, the on-disk cache, and sidecar files.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use lofty::picture::{APE_PICTURE_TYPES, Picture, PictureType};
use lofty::tag::Tag;

use crate::paths;
use crate::scan::extension_is;

/// Extensions that store APEv2 tags in this library. Pictures in APEv2 are
/// binary items, not a picture list, so the formats that use it need the
/// fallback in [`ape_cover`]; every other format would only pay for a seek
/// that can never find a tag.
const APEV2_EXTENSIONS: &[&str] = &["wv", "ape", "tta", "shn", "mp3"];
/// Image extensions a relaxed scan may borrow from the audio directory.
const SIDECAR_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];

/// APEv2 footer/header size.
const APE_FOOTER_LEN: u64 = 32;
/// An MP3 with both tags keeps its ID3v1 block after the APEv2 tag.
const ID3V1_LEN: u64 = 128;
/// APEv2 keys are 2-255 bytes by spec.
const APE_KEY_MAX: usize = 255;
/// A cover bigger than this is not allocated; no real album art comes close.
const APE_COVER_MAX: u64 = 32 * 1024 * 1024;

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
    if mime.eq_ignore_ascii_case("image/jpeg") || mime.eq_ignore_ascii_case("image/jpg") {
        Some("jpg")
    } else if mime.eq_ignore_ascii_case("image/png") {
        Some("png")
    } else if mime.eq_ignore_ascii_case("image/gif") {
        Some("gif")
    } else if mime.eq_ignore_ascii_case("image/bmp") {
        Some("bmp")
    } else if mime.eq_ignore_ascii_case("image/tiff") {
        Some("tif")
    } else if mime.eq_ignore_ascii_case("image/webp") {
        Some("webp")
    } else {
        None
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

/// Caches the sidecar lookup per directory for one scan, so an album with no
/// embedded art lists its directory once instead of once per track.
#[derive(Default)]
pub(super) struct SidecarCache {
    directories: HashMap<PathBuf, Option<String>>,
}

impl SidecarCache {
    pub(super) fn cover_for(&mut self, audio_path: &Path) -> Option<String> {
        let directory = audio_path.parent()?;
        if let Some(cover) = self.directories.get(directory) {
            return cover.clone();
        }

        let cover = sidecar_cover(audio_path);
        self.directories
            .insert(directory.to_path_buf(), cover.clone());
        cover
    }
}

pub(super) fn sidecar_cover(audio_path: &Path) -> Option<String> {
    let directory = audio_path.parent()?;
    let mut best: Option<(u8, String)> = None;
    let mut generic: Option<String> = None;
    let mut generic_count = 0usize;

    for entry in std::fs::read_dir(directory).ok()?.flatten() {
        if !entry
            .file_type()
            .map(|file_type| file_type.is_file())
            .unwrap_or(false)
        {
            continue;
        }

        let path = entry.path();
        if !extension_is(&path, SIDECAR_EXTENSIONS) {
            continue;
        }

        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default();

        let priority = if stem.eq_ignore_ascii_case("cover") {
            0
        } else if stem.eq_ignore_ascii_case("folder") {
            1
        } else if stem.eq_ignore_ascii_case("front") {
            2
        } else if stem.eq_ignore_ascii_case("album") {
            3
        } else if stem.eq_ignore_ascii_case("albumart") || stem.eq_ignore_ascii_case("album_art") {
            4
        } else if stem.eq_ignore_ascii_case("artwork") {
            5
        } else if stem == "封面" || stem == "专辑封面" {
            6
        } else {
            7
        };

        let value = path.to_string_lossy().into_owned();

        if priority == 7 {
            generic_count += 1;
            if generic.is_none() {
                generic = Some(value);
            }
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

    best.map(|(_, path)| path)
        .or_else(|| (generic_count == 1).then_some(generic).flatten())
}

/// APEv2 cover fallback.
///
/// WavPack, Monkey's Audio, TTA and some MP3s store the cover as a binary APEv2
/// item (`Cover Art (Front)`), and `lofty` deliberately leaves those items in
/// the source tag instead of [`Tag::pictures`](lofty::tag::Tag::pictures)
/// ("Pictures are stored as `ItemValue::Binary`" in its APE docs). Reading the
/// tag here keeps a real embedded cover from being replaced by a directory
/// guess: without it a `.wv`/`.ape` album has no cover under the strict policy
/// and the wrong one under the relaxed policy.
pub(super) fn ape_cover(audio_path: &Path) -> Option<String> {
    if !uses_apev2(audio_path) {
        return None;
    }

    let mut file = File::open(audio_path).ok()?;
    let length = file.metadata().ok()?.len();
    let footer = ape_footer(&mut file, length)?;
    let (key, value) = ape_picture(&mut file, &footer)?;

    if let Ok(picture) = Picture::from_ape_bytes(&key, &value) {
        let extension = picture
            .mime_type()
            .and_then(|mime| mime.ext())
            .unwrap_or_else(|| magic_extension(picture.data()));
        return save_cover(picture.data(), extension, audio_path);
    }

    // Some taggers store the image without the usual `filename\0` prefix;
    // accept those only when the bytes themselves are a known image.
    let extension = magic_extension(&value);
    if extension != "img" {
        return save_cover(&value, extension, audio_path);
    }
    None
}

/// Whether the file has an APEv2 picture item, without extracting it into
/// the cover cache. Used by metadata inventory on WavPack/APE (and some MP3s).
pub(crate) fn ape_cover_present(audio_path: &Path) -> bool {
    if !uses_apev2(audio_path) {
        return false;
    }
    let Ok(mut file) = File::open(audio_path) else {
        return false;
    };
    let Ok(length) = file.metadata().map(|metadata| metadata.len()) else {
        return false;
    };
    let Some(footer) = ape_footer(&mut file, length) else {
        return false;
    };
    ape_picture(&mut file, &footer).is_some()
}

fn uses_apev2(path: &Path) -> bool {
    extension_is(path, APEV2_EXTENSIONS)
}

struct ApeFooter {
    /// Offset of the first item, after the optional header.
    items_start: u64,
    /// Item region plus footer; an APEv2 header is outside this count.
    size: u64,
    item_count: u32,
}

/// Finds the tag footer. A file may end with ID3v1 after the APEv2 tag, and a
/// missing or malformed footer is a normal answer: most files have none.
fn ape_footer(file: &mut File, length: u64) -> Option<ApeFooter> {
    for trailer in [0, ID3V1_LEN] {
        let Some(footer_pos) = length.checked_sub(APE_FOOTER_LEN + trailer) else {
            continue;
        };
        if file.seek(SeekFrom::Start(footer_pos)).is_err() {
            continue;
        }

        let mut footer = [0u8; 32];
        if file.read_exact(&mut footer).is_err() || &footer[0..8] != b"APETAGEX" {
            continue;
        }

        let size = u64::from(u32::from_le_bytes([
            footer[12], footer[13], footer[14], footer[15],
        ]));
        let item_count = u32::from_le_bytes([footer[16], footer[17], footer[18], footer[19]]);
        if size < APE_FOOTER_LEN {
            continue;
        }

        let items_start = footer_pos.checked_add(APE_FOOTER_LEN)?.checked_sub(size)?;
        return Some(ApeFooter {
            items_start,
            size,
            item_count,
        });
    }
    None
}

/// Returns the best-ranked picture item, preferring a front cover over the
/// other `Cover Art (...)` keys.
fn ape_picture(file: &mut File, footer: &ApeFooter) -> Option<(String, Vec<u8>)> {
    let region = footer.size.checked_sub(APE_FOOTER_LEN)?;
    file.seek(SeekFrom::Start(footer.items_start)).ok()?;

    let mut reader = BufReader::new(file);
    let mut remaining = region;
    // Each item is at least an 8-byte head, one key byte and a NUL.
    let max_items = u64::from(footer.item_count).min(region / 9);
    let mut best: Option<(u8, String, Vec<u8>)> = None;

    for _ in 0..max_items {
        if remaining < 8 {
            break;
        }
        let mut head = [0u8; 8];
        if reader.read_exact(&mut head).is_err() {
            break;
        }
        remaining -= 8;

        let value_size = u64::from(u32::from_le_bytes([head[0], head[1], head[2], head[3]]));
        let Some(key) = read_ape_key(&mut reader, &mut remaining) else {
            break;
        };
        let Some(priority) = picture_priority(&key) else {
            if skip_exact(&mut reader, &mut remaining, value_size).is_err() {
                break;
            }
            continue;
        };

        let keep = value_size <= APE_COVER_MAX
            && best
                .as_ref()
                .is_none_or(|(best_priority, _, _)| priority < *best_priority);
        if keep {
            let Ok(size) = usize::try_from(value_size) else {
                break;
            };
            if value_size > remaining {
                break;
            }
            let mut value = vec![0u8; size];
            if reader.read_exact(&mut value).is_err() {
                break;
            }
            remaining -= value_size;
            best = Some((priority, key, value));
        } else if skip_exact(&mut reader, &mut remaining, value_size).is_err() {
            break;
        }
    }

    best.map(|(_, key, value)| (key, value))
}

/// `Cover Art (Front)` first, then the remaining standard APE picture keys.
fn picture_priority(key: &str) -> Option<u8> {
    if key.eq_ignore_ascii_case("Cover Art (Front)") {
        return Some(0);
    }

    APE_PICTURE_TYPES
        .iter()
        .position(|candidate| key.eq_ignore_ascii_case(candidate))
        .map(|index| (index + 1) as u8)
}

fn read_ape_key<R: Read>(reader: &mut R, remaining: &mut u64) -> Option<String> {
    let mut key = Vec::new();
    let mut byte = [0u8; 1];

    loop {
        if *remaining == 0 {
            return None;
        }
        reader.read_exact(&mut byte).ok()?;
        *remaining -= 1;
        if byte[0] == 0 {
            break;
        }
        if key.len() == APE_KEY_MAX {
            return None;
        }
        key.push(byte[0]);
    }

    String::from_utf8(key).ok().filter(|key| !key.is_empty())
}

/// Advances over a value without copying it through userspace. The tag region
/// bound is tracked explicitly so `BufReader::seek` can skip large non-picture
/// items (lyrics, cuesheets) in one syscall.
fn skip_exact<R: Read + Seek>(
    reader: &mut R,
    remaining: &mut u64,
    bytes: u64,
) -> std::io::Result<()> {
    if bytes > *remaining {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let offset = i64::try_from(bytes).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "APEv2 item too large")
    })?;
    reader.seek(SeekFrom::Current(offset))?;
    *remaining -= bytes;
    Ok(())
}

/// Builds an APEv2 tag for tests. Shared with the scan tests, which append one
/// to a real container instead of inventing a second tag layout.
#[cfg(test)]
pub(super) fn ape_tag(items: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (key, value) in items {
        bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes()); // binary item
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(value);
    }

    let size = (bytes.len() + APE_FOOTER_LEN as usize) as u32;
    bytes.extend_from_slice(b"APETAGEX");
    bytes.extend_from_slice(&2000u32.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(&(items.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes()); // no header
    bytes.extend_from_slice(&[0u8; 8]);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    const COVER_PNG: &[u8] = include_bytes!("../../../../assets/icon/v1vid-16.png");

    fn temp_file(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};

        // Tests run in parallel and two of them use `track.wv`; a pid-only
        // directory makes one test's cleanup delete the other's directory
        // before its write (manifesting as a transient NotFound on Windows).
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "v1vid-ape-cover-{}-{unique}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        (directory.clone(), directory.join(name))
    }

    fn front_cover_value() -> Vec<u8> {
        let mut value = b"cover.png\0".to_vec();
        value.extend_from_slice(COVER_PNG);
        value
    }

    fn write_tagged(path: &Path, trailer: &[u8], value: &[u8]) {
        let mut bytes = b"AUDIO".to_vec();
        bytes.extend_from_slice(&ape_tag(&[("Cover Art (Front)", value)]));
        bytes.extend_from_slice(trailer);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn reads_an_apev2_front_cover() {
        let (directory, path) = temp_file("track.wv");
        write_tagged(&path, b"", &front_cover_value());

        let cover = ape_cover(&path).expect("APEv2 cover");
        assert!(cover.ends_with(".png"));
        assert_eq!(std::fs::read(&cover).unwrap(), COVER_PNG);

        let _ = std::fs::remove_file(&cover);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn finds_an_apev2_tag_before_id3v1() {
        let (directory, path) = temp_file("track.mp3");
        let mut id3v1 = b"TAG".to_vec();
        id3v1.resize(ID3V1_LEN as usize, 0);
        write_tagged(&path, &id3v1, &front_cover_value());

        let cover = ape_cover(&path).expect("APEv2 cover before ID3v1");
        assert!(cover.ends_with(".png"));

        let _ = std::fs::remove_file(&cover);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn ignores_an_apev2_tag_without_a_picture() {
        let (directory, path) = temp_file("track.wv");
        let tag = ape_tag(&[("Title", b"Only text")]);
        std::fs::write(&path, [b"AUDIO".as_slice(), &tag].concat()).unwrap();

        assert!(ape_cover(&path).is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn ignores_apev2_tags_on_other_extensions() {
        let (directory, path) = temp_file("track.flac");
        write_tagged(&path, b"", &front_cover_value());

        assert!(ape_cover(&path).is_none());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn skips_a_large_non_picture_item_before_the_front_cover() {
        let (directory, path) = temp_file("track-skip.wv");
        let filler = vec![0xA5u8; 64 * 1024];
        let tag = ape_tag(&[
            ("Cuesheet", filler.as_slice()),
            ("Cover Art (Front)", front_cover_value().as_slice()),
        ]);
        std::fs::write(&path, [b"AUDIO".as_slice(), &tag].concat()).unwrap();

        let cover = ape_cover(&path).expect("cover after skipped item");
        assert_eq!(std::fs::read(&cover).unwrap(), COVER_PNG);

        let _ = std::fs::remove_file(&cover);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn prefers_the_front_cover_over_other_pictures() {
        let (directory, path) = temp_file("track.ape");
        let front = front_cover_value();
        let back = {
            let mut value = b"back.png\0".to_vec();
            value.extend_from_slice(include_bytes!("../../../../assets/icon/v1vid-24.png"));
            value
        };
        let tag = ape_tag(&[
            ("Cover Art (Back)", back.as_slice()),
            ("Cover Art (Front)", front.as_slice()),
        ]);
        std::fs::write(&path, [b"AUDIO".as_slice(), &tag].concat()).unwrap();

        let cover = ape_cover(&path).expect("front cover");
        assert_eq!(std::fs::read(&cover).unwrap(), COVER_PNG);

        let _ = std::fs::remove_file(&cover);
        let _ = std::fs::remove_dir_all(&directory);
    }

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
