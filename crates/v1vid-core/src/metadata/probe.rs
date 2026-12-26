//! Read-only probe of raw tags, covers and file state.
//!
//! The library scanner fills a fallback title from the file name, so a
//! database `Track` cannot tell whether a title tag is actually present.
//! Inventory and planning therefore read the real tags here instead.

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use id3::TagLike;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};

use crate::decode::dsd;
use crate::error::{Error, Result};
use crate::scan::cover::ape_cover_present;

pub const WRITABLE_EXTENSIONS: &[&str] = &["flac", "opus", "mp3", "m4a", "mp4", "wav"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<String>,
    pub track_total: Option<String>,
    pub disc_no: Option<String>,
    pub disc_total: Option<String>,
    pub year: Option<String>,
    pub genre: Option<String>,
}

impl RawTags {
    pub fn field(&self, field: crate::api::dto::MetadataField) -> Option<&str> {
        use crate::api::dto::MetadataField;
        match field {
            MetadataField::Title => self.title.as_deref(),
            MetadataField::Artist => self.artist.as_deref(),
            MetadataField::Album => self.album.as_deref(),
            MetadataField::AlbumArtist => self.album_artist.as_deref(),
            MetadataField::TrackNo => self.track_no.as_deref(),
            MetadataField::DiscNo => self.disc_no.as_deref(),
            MetadataField::Year => self.year.as_deref(),
            MetadataField::Genre => self.genre.as_deref(),
            MetadataField::Cover => None,
        }
    }

    pub fn field_total(&self, field: crate::api::dto::MetadataField) -> Option<&str> {
        use crate::api::dto::MetadataField;
        match field {
            MetadataField::TrackNo => self.track_total.as_deref(),
            MetadataField::DiscNo => self.disc_total.as_deref(),
            _ => None,
        }
    }

    pub fn set(&mut self, field: crate::api::dto::MetadataField, value: Option<String>) {
        use crate::api::dto::MetadataField;
        match field {
            MetadataField::Title => self.title = value,
            MetadataField::Artist => self.artist = value,
            MetadataField::Album => self.album = value,
            MetadataField::AlbumArtist => self.album_artist = value,
            MetadataField::TrackNo => self.track_no = value,
            MetadataField::DiscNo => self.disc_no = value,
            MetadataField::Year => self.year = value,
            MetadataField::Genre => self.genre = value,
            MetadataField::Cover => {}
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProbedFile {
    pub path: String,
    pub format: String,
    pub writable: bool,
    pub readable: bool,
    pub size: u64,
    pub mtime: i64,
    pub duration_ms: Option<u64>,
    pub tags: RawTags,
    pub has_cover: bool,
}

impl ProbedFile {
    pub fn missing(&self, field: crate::api::dto::MetadataField) -> bool {
        use crate::api::dto::MetadataField;
        match field {
            MetadataField::Cover => !self.has_cover,
            other => self
                .tags
                .field(other)
                .map(|value| value.trim().is_empty())
                .unwrap_or(true),
        }
    }
}

pub fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_writable_format(format: &str) -> bool {
    WRITABLE_EXTENSIONS.contains(&format)
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn tag_string(tag: &Tag, key: ItemKey) -> Option<String> {
    non_empty(tag.get_string(key))
}

fn raw_from_lofty(tag: &Tag) -> (RawTags, bool) {
    // `ItemKey::RecordingDate` (TDRC/DATE) may carry "2016-06-03"; keep it as
    // text. Fall back to the parsed accessor when the raw item is absent.
    let year = tag_string(tag, ItemKey::Year)
        .or_else(|| tag_string(tag, ItemKey::RecordingDate))
        .or_else(|| tag.date().map(|date| date.to_string()));
    let number_with_total = |number_key: ItemKey, total_key: ItemKey, fallback: Option<u32>| {
        let number =
            tag_string(tag, number_key).or_else(|| fallback.map(|value| value.to_string()))?;
        match tag_string(tag, total_key) {
            Some(total) => Some(format!("{number}/{total}")),
            None => Some(number),
        }
    };
    let tags = RawTags {
        title: tag_string(tag, ItemKey::TrackTitle),
        artist: tag_string(tag, ItemKey::TrackArtist)
            .or_else(|| tag_string(tag, ItemKey::AlbumArtist)),
        album: tag_string(tag, ItemKey::AlbumTitle),
        album_artist: tag_string(tag, ItemKey::AlbumArtist),
        track_no: number_with_total(ItemKey::TrackNumber, ItemKey::TrackTotal, tag.track()),
        track_total: tag_string(tag, ItemKey::TrackTotal),
        disc_no: number_with_total(ItemKey::DiscNumber, ItemKey::DiscTotal, tag.disk()),
        disc_total: tag_string(tag, ItemKey::DiscTotal),
        year,
        genre: tag_string(tag, ItemKey::Genre),
    };
    let has_cover = tag
        .pictures()
        .iter()
        .any(|picture| !picture.data().is_empty());
    (tags, has_cover)
}

fn read_lofty(path: &Path) -> Option<lofty::file::TaggedFile> {
    if let Ok(tagged) = lofty::read_from_path(path) {
        return Some(tagged);
    }
    let without_tags = ParseOptions::new()
        .read_tags(false)
        .parsing_mode(ParsingMode::Strict);
    Probe::open(path)
        .and_then(|probe| probe.options(without_tags).read())
        .ok()
}

fn read_id3_tag(path: &Path, offset: u64) -> Option<id3::Tag> {
    if offset == 0 {
        return None;
    }
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    id3::Tag::read_from2(&mut file).ok()
}

fn id3_frame_text(tag: &id3::Tag, id: &str) -> Option<String> {
    for frame in tag.frames() {
        if frame.id() == id
            && let id3::frame::Content::Text(text) = frame.content()
        {
            return non_empty(Some(text.as_str()));
        }
    }
    None
}

fn pair_total(value: Option<&str>) -> Option<String> {
    let (_, total) = value?.split_once('/')?;
    non_empty(Some(total))
}

fn raw_from_id3(tag: &id3::Tag) -> (RawTags, bool) {
    let track_no =
        id3_frame_text(tag, "TRCK").or_else(|| tag.track().map(|value| value.to_string()));
    let disc_no = id3_frame_text(tag, "TPOS").or_else(|| tag.disc().map(|value| value.to_string()));
    let tags = RawTags {
        title: non_empty(tag.title()),
        artist: non_empty(tag.artist()),
        album: non_empty(tag.album()),
        album_artist: non_empty(tag.album_artist()),
        track_total: pair_total(track_no.as_deref()),
        track_no,
        disc_total: pair_total(disc_no.as_deref()),
        disc_no,
        year: tag
            .year()
            .map(|value| value.to_string())
            .or_else(|| tag.date_recorded().map(|date| date.to_string())),
        genre: non_empty(tag.genre()),
    };
    let has_cover = tag.pictures().next().is_some();
    (tags, has_cover)
}

fn probe_dsd(path: &Path, format: &str) -> Result<(RawTags, bool, Option<u64>)> {
    if format == "dsf" {
        let header = dsd::DsfHeader::read(path).map_err(|error| Error::Tag(error.to_string()))?;
        let tag = read_id3_tag(path, header.metadata_offset);
        let (tags, has_cover) = tag
            .as_ref()
            .map(raw_from_id3)
            .unwrap_or_else(|| (RawTags::default(), false));
        return Ok((tags, has_cover, Some(header.duration_ms())));
    }
    if format == "dff" {
        let header = dsd::DffHeader::read(path).map_err(|error| Error::Tag(error.to_string()))?;
        let tag = header
            .id3_offset
            .and_then(|offset| read_id3_tag(path, offset));
        let (tags, has_cover) = tag
            .as_ref()
            .map(raw_from_id3)
            .unwrap_or_else(|| (RawTags::default(), false));
        // bytes_per_channel counts packed DSD bytes; each byte is 8 samples.
        let duration_ms = header
            .bytes_per_channel
            .checked_mul(8)
            .and_then(|samples| samples.checked_mul(1000))
            .and_then(|value| value.checked_div(u64::from(header.sample_rate.max(1))));
        return Ok((tags, has_cover, duration_ms));
    }
    Err(Error::Tag(format!("unsupported DSD format: {format}")))
}

/// Reads the raw tags of one media file. Never modifies the file.
pub fn probe_file(path: &Path) -> Result<ProbedFile> {
    let metadata = std::fs::metadata(path)?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let format = extension_of(path);
    let writable = is_writable_format(&format);
    let size = metadata.len();
    let path_string = path.to_string_lossy().into_owned();

    if format == "dsf" || format == "dff" {
        let (tags, has_cover, duration_ms) = probe_dsd(path, &format)?;
        return Ok(ProbedFile {
            path: path_string,
            format,
            writable,
            readable: true,
            size,
            mtime,
            duration_ms,
            tags,
            has_cover,
        });
    }

    let Some(tagged) = read_lofty(path) else {
        return Ok(ProbedFile {
            path: path_string,
            format,
            writable,
            readable: false,
            size,
            mtime,
            duration_ms: None,
            tags: RawTags::default(),
            has_cover: false,
        });
    };
    let properties = tagged.properties();
    let duration_ms =
        (!properties.duration().is_zero()).then(|| properties.duration().as_millis() as u64);
    // Merge fields across all tags, primary first, so a file that carries
    // both e.g. RIFF INFO/ID3v1 and ID3v2 does not look like it lost fields
    // merely because a secondary tag is the only place holding them.
    let mut tags = RawTags::default();
    let mut has_cover = false;
    let mut saw_tag = false;
    if let Some(primary) = tagged.primary_tag() {
        saw_tag = true;
        let (primary_tags, primary_cover) = raw_from_lofty(primary);
        merge_missing(&mut tags, primary_tags);
        has_cover |= primary_cover;
    }
    for tag in tagged.tags() {
        saw_tag = true;
        let (other_tags, other_cover) = raw_from_lofty(tag);
        merge_missing(&mut tags, other_tags);
        has_cover |= other_cover;
    }
    // Raw ID3 may exist when lofty sees no tag of its own.
    if !saw_tag && let Some(id3) = id3::Tag::read_from_path(path).ok().as_ref() {
        let (id3_tags, id3_cover) = raw_from_id3(id3);
        merge_missing(&mut tags, id3_tags);
        has_cover |= id3_cover;
    }
    let has_cover = has_cover || (!writable && ape_cover_present(path));
    // APEv2 covers can coexist with a lofty-readable tag (notably MP3 and
    // WavPack); check the binary item when lofty's picture list is empty.
    let has_cover =
        has_cover || (matches!(format.as_str(), "wv" | "ape" | "mp3") && ape_cover_present(path));

    Ok(ProbedFile {
        path: path_string,
        format,
        writable,
        readable: true,
        size,
        mtime,
        duration_ms,
        tags,
        has_cover,
    })
}

fn merge_missing(primary: &mut RawTags, fallback: RawTags) {
    use crate::api::dto::MetadataField;
    if primary.track_total.is_none() {
        primary.track_total = fallback.track_total.clone();
    }
    if primary.disc_total.is_none() {
        primary.disc_total = fallback.disc_total.clone();
    }
    if let (Some(number), Some(total)) = (primary.track_no.as_mut(), primary.track_total.as_deref())
        && !number.contains('/')
    {
        *number = format!("{number}/{total}");
    }
    if let (Some(number), Some(total)) = (primary.disc_no.as_mut(), primary.disc_total.as_deref())
        && !number.contains('/')
    {
        *number = format!("{number}/{total}");
    }
    for field in [
        MetadataField::Title,
        MetadataField::Artist,
        MetadataField::Album,
        MetadataField::AlbumArtist,
        MetadataField::TrackNo,
        MetadataField::DiscNo,
        MetadataField::Year,
        MetadataField::Genre,
    ] {
        let missing = primary
            .field(field)
            .map(|value| value.trim().is_empty())
            .unwrap_or(true);
        if missing && let Some(value) = fallback.field(field) {
            primary.set(field, Some(value.to_string()));
        }
    }
}

/// Raw-field probe used inside `write` to confirm the planned old values are
/// still present just before replacing the file.
pub fn current_field(tags: &RawTags, field: crate::api::dto::MetadataField) -> Option<String> {
    tags.field(field).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "v1vid-probe-{}-{}-{}",
            std::process::id(),
            name,
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn raw_tags_do_not_use_filename_title_fallback() {
        let dir = temp_dir("raw-title");
        let path = dir.join("01 - Fallback Name.flac");
        // Not a valid FLAC: probe reports unreadable instead of inventing tags.
        std::fs::write(&path, b"not audio").unwrap();
        let probed = probe_file(&path).unwrap();
        assert!(!probed.readable);
        assert!(probed.missing(crate::api::dto::MetadataField::Title));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn probes_supported_fixture_formats_as_readable_and_writable() {
        let dir = temp_dir("fixtures");
        let cases: &[(&str, &[u8])] = &[
            ("flac", include_bytes!("../../tests/fixtures/tag_test.flac")),
            ("mp3", include_bytes!("../../tests/fixtures/tag_test.mp3")),
            ("m4a", include_bytes!("../../tests/fixtures/tag_test.m4a")),
            (
                "opus",
                include_bytes!("../../tests/fixtures/opus_quad.opus"),
            ),
        ];
        for (format, bytes) in cases {
            let path = dir.join(format!("fixture.{format}"));
            std::fs::write(&path, bytes).unwrap();
            let probed = probe_file(&path).unwrap();
            assert!(probed.readable, "{format}");
            assert!(probed.writable, "{format}");
            assert_eq!(probed.format, *format);
            assert_eq!(probed.size, bytes.len() as u64);
            assert!(probed.duration_ms.is_some(), "{format}");
            assert!(probed.missing(crate::api::dto::MetadataField::Title));
            assert!(!probed.has_cover, "{format}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
