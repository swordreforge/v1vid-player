//! Per-file metadata and tag extraction for the scanner.
//!
//! The walk, CUE handling and persistence live in `scan.rs`; this module owns
//! everything that turns one media path into a `Track`, including the DSD
//! headers and their ID3 replay-gain/cover extensions.

use std::io::{Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use id3::TagLike;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::mp4::{Mp4Codec, Mp4File};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};

use crate::decode::dsd;
use crate::model::Track;
use crate::replaygain::{parse_gain_db, parse_peak};
use crate::scan::ScanOptions;
use crate::scan::cover::{
    SidecarCache, ape_cover, cover_extension, embedded_cover, magic_extension, save_cover,
};
use crate::scan::extension_is;

/// Keep the split-album convention durable across rescans: an album directory
/// renamed to `... (Instrumental)` names instrumental tracks accordingly even
/// when their embedded album tag still carries the original title.
pub(super) fn album_with_directory_convention(album: String, path: &Path) -> String {
    let album_dir = crate::album::album_dir_for_media(path);
    let Some(directory_name) = album_dir.file_name().and_then(|value| value.to_str()) else {
        return album;
    };
    let directory_lower = directory_name.to_ascii_lowercase();
    if !directory_lower.contains("(instrumental)") {
        return album;
    }
    if album.to_ascii_lowercase().contains("instrumental") {
        return album;
    }
    let trimmed = album.trim();
    if trimmed.is_empty() {
        directory_name.to_string()
    } else {
        format!("{trimmed} (Instrumental)")
    }
}

/// Label stored in `Track.codec` for the file.
///
/// MP4/M4A can carry AAC or ALAC, which the generic `TaggedFile` API hides
/// behind `Mp4`. Re-read only the MP4 properties to keep lossless ranking
/// deterministic instead of guessing from the bitrate.
fn codec_label(path: &Path, file_type: FileType) -> String {
    if matches!(file_type, FileType::Mp4)
        && let Some(codec) = mp4_codec_label(path)
    {
        return codec.to_string();
    }
    format!("{file_type:?}")
}

fn mp4_codec_label(path: &Path) -> Option<&'static str> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let parse_options = ParseOptions::new().read_tags(false);
    let mp4 = Mp4File::read_from(&mut reader, parse_options).ok()?;
    Some(match mp4.properties().codec() {
        Mp4Codec::ALAC => "ALAC",
        Mp4Codec::AAC => "AAC",
        Mp4Codec::FLAC => "FLAC",
        Mp4Codec::MP3 => "MP3",
        _ => "Mp4",
    })
}

/// Reads one track with a fresh sidecar cache. The library scan uses the
/// shared-cache form so an album's directory is listed once, not per track.
pub fn read_track(path: &Path, options: ScanOptions) -> Option<Track> {
    let mut sidecars = SidecarCache::default();
    read_track_cached(path, options, &mut sidecars)
}

pub(super) fn read_track_cached(
    path: &Path,
    options: ScanOptions,
    sidecars: &mut SidecarCache,
) -> Option<Track> {
    if extension_is(path, &["dsf"]) {
        return read_dsf_track(path, options, sidecars);
    }

    if extension_is(path, &["dff"]) {
        return read_dff_track(path, options, sidecars);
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
    let album = album_with_directory_convention(album, path);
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
        // APEv2 pictures never reach `Tag::pictures()`; this covers WavPack,
        // Monkey's Audio and MP3 files that carry the art there.
        .or_else(|| ape_cover(path))
        .or_else(|| sidecar_cover_if(path, options, sidecars));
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
        codec: Some(codec_label(path, tagged.file_type())),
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
        media_path: None,
        reference: None,
        cue_start_ms: None,
        cue_end_ms: None,
    })
}

/// Sidecar lookup, unless the strict cover policy forbids guessing.
fn sidecar_cover_if(
    path: &Path,
    options: ScanOptions,
    sidecars: &mut SidecarCache,
) -> Option<String> {
    if options.strict_covers {
        None
    } else {
        sidecars.cover_for(path)
    }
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

fn read_dsf_track(path: &Path, options: ScanOptions, sidecars: &mut SidecarCache) -> Option<Track> {
    let header = dsd::DsfHeader::read(path).ok()?;
    let tag = read_dsf_tag(path, header.metadata_offset);
    dsd_track(
        path,
        header.channels,
        header.sample_rate,
        header.duration_ms(),
        tag,
        options,
        sidecars,
    )
}

fn read_dff_track(path: &Path, options: ScanOptions, sidecars: &mut SidecarCache) -> Option<Track> {
    let header = dsd::DffHeader::read(path).ok()?;
    let tag = header
        .id3_offset
        .and_then(|offset| read_dsf_tag(path, offset));
    dsd_track(
        path,
        header.channels,
        header.sample_rate,
        header.duration_ms(),
        tag,
        options,
        sidecars,
    )
}

/// Track row for a DSD file. DSF and DSDIFF differ only in how the header and
/// tag are found; everything the library shows is built here.
fn dsd_track(
    path: &Path,
    channels: usize,
    sample_rate: u32,
    duration_ms: u64,
    tag: Option<id3::Tag>,
    options: ScanOptions,
    sidecars: &mut SidecarCache,
) -> Option<Track> {
    let metadata = std::fs::metadata(path).ok()?;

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
    let album = album_with_directory_convention(album, path);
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
        .or_else(|| sidecar_cover_if(path, options, sidecars));
    let replaygain = tag.as_ref().map(dsf_replaygain).unwrap_or_default();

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
        duration_ms,
        bitrate: Some(sample_rate / 1000 * channels as u32),
        sample_rate: Some(sample_rate),
        channels: Some(channels as u32),
        codec: Some("DSD".to_string()),
        cover_path,
        size: metadata.len(),
        mtime,
        replaygain_track_gain: replaygain.track_gain,
        replaygain_track_peak: replaygain.track_peak,
        replaygain_album_gain: replaygain.album_gain,
        replaygain_album_peak: replaygain.album_peak,
        lufs: None,
        lufs_peak: None,
        album_lufs: None,
        album_lufs_peak: None,
        media_path: None,
        reference: None,
        cue_start_ms: None,
        cue_end_ms: None,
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

#[derive(Default)]
struct DsfReplayGain {
    track_gain: Option<f32>,
    track_peak: Option<f32>,
    album_gain: Option<f32>,
    album_peak: Option<f32>,
}

/// Reads all four DSD replay-gain frames in one pass over the tag.
fn dsf_replaygain(tag: &id3::Tag) -> DsfReplayGain {
    let mut values = DsfReplayGain::default();

    for frame in tag.frames() {
        let id3::frame::Content::ExtendedText(text) = frame.content() else {
            continue;
        };
        if text
            .description
            .eq_ignore_ascii_case("REPLAYGAIN_TRACK_GAIN")
        {
            if values.track_gain.is_none() {
                values.track_gain = parse_gain_db(&text.value);
            }
        } else if text
            .description
            .eq_ignore_ascii_case("REPLAYGAIN_TRACK_PEAK")
        {
            if values.track_peak.is_none() {
                values.track_peak = parse_peak(&text.value);
            }
        } else if text
            .description
            .eq_ignore_ascii_case("REPLAYGAIN_ALBUM_GAIN")
        {
            if values.album_gain.is_none() {
                values.album_gain = parse_gain_db(&text.value);
            }
        } else if text
            .description
            .eq_ignore_ascii_case("REPLAYGAIN_ALBUM_PEAK")
            && values.album_peak.is_none()
        {
            values.album_peak = parse_peak(&text.value);
        }
    }

    values
}

fn dsf_cover(tag: &id3::Tag, audio_path: &Path) -> Option<String> {
    let mut pictures = tag.pictures();
    let first = pictures.next()?;
    let picture = if first.picture_type == id3::frame::PictureType::CoverFront {
        first
    } else {
        pictures
            .find(|picture| picture.picture_type == id3::frame::PictureType::CoverFront)
            .unwrap_or(first)
    };

    let extension =
        cover_extension(&picture.mime_type).unwrap_or_else(|| magic_extension(&picture.data));

    save_cover(&picture.data, extension, audio_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use id3::frame::{Content, ExtendedText, Frame};
    use std::path::PathBuf;

    fn extended_text(description: &str, value: &str) -> Frame {
        Frame::with_content(
            "TXXX",
            Content::ExtendedText(ExtendedText {
                description: description.into(),
                value: value.into(),
            }),
        )
    }

    #[test]
    fn mp4_scan_distinguishes_alac_from_aac() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let alac = read_track(
            &fixture_root.join("audio_test/alac_96k_24b_stereo.m4a"),
            ScanOptions::default(),
        )
        .expect("ALAC track");
        assert_eq!(alac.codec.as_deref(), Some("ALAC"));
        assert!(crate::variant::is_lossless(&alac));

        let aac = read_track(
            &fixture_root.join("slim/song_aac_128.m4a"),
            ScanOptions::default(),
        )
        .expect("AAC track");
        assert_eq!(aac.codec.as_deref(), Some("AAC"));
        assert!(!crate::variant::is_lossless(&aac));
    }

    #[test]
    fn dsd_replaygain_reads_gain_and_peak_frames() {
        let mut tag = id3::Tag::new();
        tag.add_frame(extended_text("REPLAYGAIN_TRACK_GAIN", "-7.25 dB"));
        tag.add_frame(extended_text("REPLAYGAIN_TRACK_PEAK", "0.98"));
        tag.add_frame(extended_text("REPLAYGAIN_ALBUM_GAIN", "-8.5 dB"));
        tag.add_frame(extended_text("REPLAYGAIN_ALBUM_PEAK", "-1.0"));

        let values = dsf_replaygain(&tag);
        assert_eq!(values.track_gain, Some(-7.25));
        assert_eq!(values.track_peak, Some(0.98));
        assert_eq!(values.album_gain, Some(-8.5));
        assert_eq!(values.album_peak, None, "negative peak is invalid");
    }
    #[test]
    fn instrumental_directory_name_keeps_album_split_across_rescans() {
        let path = |parts: &[&str]| {
            let mut path = PathBuf::new();
            for part in parts {
                path.push(part);
            }
            path
        };
        let instrumental = path(&[
            "music",
            "纯音乐",
            "Artist",
            "Album (Instrumental)",
            "01.flac",
        ]);
        let album = album_with_directory_convention("Album".into(), &instrumental);
        assert_eq!(album, "Album (Instrumental)");
        assert_eq!(
            album_with_directory_convention("Album (Instrumental)".into(), &instrumental),
            "Album (Instrumental)"
        );
        assert_eq!(
            album_with_directory_convention(
                "Album".into(),
                &path(&["music", "Artist", "Album", "01.flac"]),
            ),
            "Album"
        );
        assert_eq!(
            album_with_directory_convention(
                "Album".into(),
                &path(&[
                    "music",
                    "纯音乐",
                    "Artist",
                    "Album (Instrumental)",
                    "Disc 1",
                    "01.flac",
                ]),
            ),
            "Album (Instrumental)"
        );
    }
}
