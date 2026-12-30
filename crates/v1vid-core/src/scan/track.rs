//! Per-file metadata and tag extraction for the scanner.
//!
//! The walk, CUE handling and persistence live in `scan.rs`; this module owns
//! everything that turns one media path into a `Track`, including the DSD
//! headers and their ID3 replay-gain/cover extensions.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use id3::TagLike;
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::mp4::{Mp4Codec, Mp4File};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};

use crate::decode::dsd;
use crate::decode::wave::{self, WaveReader};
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

    if extension_is(path, &["caf"]) {
        return read_caf_track(path, options, sidecars);
    }

    if extension_is(path, &["tta"]) {
        return read_tta_track(path, options, sidecars);
    }

    if extension_is(path, &["shn"]) {
        return read_shn_track(path, options, sidecars);
    }

    let extension = path.extension().and_then(|value| value.to_str());
    if wave::is_special_wave(path, extension) {
        return read_wave_container_track(path, options, sidecars);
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

    let mut track = Track {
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
    };
    if extension_is(path, &["wv"])
        && let Some(info) = crate::decode::wavpack::probe_dsd(path)
    {
        track.codec = Some("DSD".to_string());
        track.sample_rate = Some(info.sample_rate);
        track.channels = u32::try_from(info.channels).ok();
        track.duration_ms = info.duration_ms;
        track.bitrate = track
            .channels
            .map(|channels| info.sample_rate / 1000 * channels);
    }
    Some(track)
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

#[derive(Default)]
struct PlainTags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    track_no: Option<u32>,
    disc_no: Option<u32>,
    year: Option<i32>,
}

struct TtaHeaderInfo {
    sample_rate: u32,
    channels: u16,
    duration_ms: u64,
    bitrate: Option<u32>,
}

fn parse_tta_header(path: &Path) -> Option<TtaHeaderInfo> {
    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 10 {
        return None;
    }
    let mut head = [0u8; 10];
    file.read_exact(&mut head).ok()?;
    let stream_start = if &head[..3] == b"ID3" {
        let major = head[3];
        if !(2..=4).contains(&major) || head[6..10].iter().any(|byte| byte & 0x80 != 0) {
            return None;
        }
        let size = u64::from(
            (u32::from(head[6]) << 21)
                | (u32::from(head[7]) << 14)
                | (u32::from(head[8]) << 7)
                | u32::from(head[9]),
        );
        let footer = if major == 4 && head[5] & 0x10 != 0 {
            10
        } else {
            0
        };
        let offset = 10u64.checked_add(size)?.checked_add(footer)?;
        if offset.checked_add(22)? > file_len {
            return None;
        }
        offset
    } else if &head[..4] == b"TTA1" {
        0
    } else {
        return None;
    };
    file.seek(SeekFrom::Start(stream_start)).ok()?;
    let mut header = [0u8; 22];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"TTA1" {
        return None;
    }
    if crate::decode::tta::crc32_ieee(&header[..18])
        != u32::from_le_bytes(header[18..22].try_into().ok()?)
    {
        return None;
    }
    let format = u16::from_le_bytes(header[4..6].try_into().ok()?);
    if format != 1 {
        return None;
    }
    let channels = u16::from_le_bytes(header[6..8].try_into().ok()?);
    let bits = u16::from_le_bytes(header[8..10].try_into().ok()?);
    let sample_rate = u32::from_le_bytes(header[10..14].try_into().ok()?);
    let total_samples = u32::from_le_bytes(header[14..18].try_into().ok()?);
    if !(1..=6).contains(&channels)
        || !(16..=24).contains(&bits)
        || sample_rate == 0
        || total_samples == 0
    {
        return None;
    }
    let regular = ((u64::from(sample_rate) * 256) / 245) as u32;
    if regular == 0 {
        return None;
    }
    let frame_count = total_samples / regular + u32::from(total_samples % regular != 0);
    if frame_count == 0 || frame_count > 250_000 {
        return None;
    }
    let seek_len = u64::from(frame_count).checked_mul(4)?.checked_add(4)?;
    let payload_start = stream_start.checked_add(22)?.checked_add(seek_len)?;
    if payload_start > file_len {
        return None;
    }
    let duration_ms = u64::from(total_samples)
        .checked_mul(1000)?
        .checked_div(u64::from(sample_rate))?;
    let bitrate = (duration_ms > 0)
        .then(|| u32::try_from(file_len.saturating_mul(8) / duration_ms).ok())
        .flatten();
    Some(TtaHeaderInfo {
        sample_rate,
        channels,
        duration_ms,
        bitrate,
    })
}

struct ShnHeaderInfo {
    sample_rate: u32,
    channels: u16,
    duration_ms: u64,
    bitrate: Option<u32>,
}

fn parse_shn_header(path: &Path) -> Option<ShnHeaderInfo> {
    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let parsed = crate::decode::shn::parse_file(&mut file, file_len).ok()?;
    let duration_ms = parsed
        .host
        .total_frames
        .checked_mul(1000)?
        .checked_div(u64::from(parsed.host.sample_rate.max(1)))?;
    let bitrate = (duration_ms > 0)
        .then(|| u32::try_from(file_len.saturating_mul(8) / duration_ms).ok())
        .flatten();
    Some(ShnHeaderInfo {
        sample_rate: parsed.host.sample_rate,
        channels: parsed.host.channels,
        duration_ms,
        bitrate,
    })
}

fn read_shn_track(path: &Path, options: ScanOptions, sidecars: &mut SidecarCache) -> Option<Track> {
    let info = parse_shn_header(path)?;
    let id3 = read_raw_id3(path);
    let mut tags = PlainTags::default();
    if let Some(tag) = &id3 {
        tags.title = tag
            .title()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.artist = tag
            .artist()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.album = tag
            .album()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.album_artist = tag
            .album_artist()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.genre = tag
            .genre()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.track_no = tag.track();
        tags.disc_no = tag.disc();
        tags.year = tag.year();
    }
    if let Some(ape_tags) = read_apev2_text_tags(path) {
        merge_plain_tags(&mut tags, ape_tags);
    }
    let mut track = basic_track(
        path,
        options,
        sidecars,
        "SHN",
        info.duration_ms,
        info.bitrate,
        Some(info.sample_rate),
        Some(u32::from(info.channels)),
        tags,
    )?;
    if let Some(tag) = &id3 {
        let replaygain = dsf_replaygain(tag);
        track.replaygain_track_gain = replaygain.track_gain;
        track.replaygain_track_peak = replaygain.track_peak;
        track.replaygain_album_gain = replaygain.album_gain;
        track.replaygain_album_peak = replaygain.album_peak;
    }
    if let Some(cover) = id3
        .as_ref()
        .and_then(|tag| dsf_cover(tag, path))
        .or_else(|| ape_cover(path))
    {
        track.cover_path = Some(cover);
    }
    Some(track)
}

fn merge_plain_tags(into: &mut PlainTags, from: PlainTags) {
    if from.title.is_some() {
        into.title = from.title;
    }
    if from.artist.is_some() {
        into.artist = from.artist;
    }
    if from.album.is_some() {
        into.album = from.album;
    }
    if from.album_artist.is_some() {
        into.album_artist = from.album_artist;
    }
    if from.genre.is_some() {
        into.genre = from.genre;
    }
    if from.track_no.is_some() {
        into.track_no = from.track_no;
    }
    if from.disc_no.is_some() {
        into.disc_no = from.disc_no;
    }
    if from.year.is_some() {
        into.year = from.year;
    }
}

fn read_tta_track(path: &Path, options: ScanOptions, sidecars: &mut SidecarCache) -> Option<Track> {
    let info = parse_tta_header(path)?;
    let id3 = read_raw_id3(path);
    let mut tags = PlainTags::default();
    if let Some(tag) = &id3 {
        tags.title = tag
            .title()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.artist = tag
            .artist()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.album = tag
            .album()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.album_artist = tag
            .album_artist()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.genre = tag
            .genre()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        tags.track_no = tag.track();
        tags.disc_no = tag.disc();
        tags.year = tag.year();
    }
    if let Some(ape_tags) = read_apev2_text_tags(path) {
        merge_plain_tags(&mut tags, ape_tags);
    }
    let mut track = basic_track(
        path,
        options,
        sidecars,
        "TTA",
        info.duration_ms,
        info.bitrate,
        Some(info.sample_rate),
        Some(u32::from(info.channels)),
        tags,
    )?;
    if let Some(tag) = &id3 {
        let replaygain = dsf_replaygain(tag);
        track.replaygain_track_gain = replaygain.track_gain;
        track.replaygain_track_peak = replaygain.track_peak;
        track.replaygain_album_gain = replaygain.album_gain;
        track.replaygain_album_peak = replaygain.album_peak;
    }
    if let Some(cover) = id3
        .as_ref()
        .and_then(|tag| dsf_cover(tag, path))
        .or_else(|| ape_cover(path))
    {
        track.cover_path = Some(cover);
    }
    Some(track)
}

fn read_apev2_text_tags(path: &Path) -> Option<PlainTags> {
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    for trailer in [0u64, 128] {
        let Some(footer_pos) = length.checked_sub(32 + trailer) else {
            continue;
        };
        file.seek(SeekFrom::Start(footer_pos)).ok()?;
        let mut footer = [0u8; 32];
        if file.read_exact(&mut footer).is_err() || &footer[..8] != b"APETAGEX" {
            continue;
        }
        let size = u64::from(u32::from_le_bytes(footer[12..16].try_into().ok()?));
        let item_count = u32::from_le_bytes(footer[16..20].try_into().ok()?);
        if !(32..=16 * 1024 * 1024).contains(&size) {
            return None;
        }
        let items_start = footer_pos.checked_add(32)?.checked_sub(size)?;
        let region_len = usize::try_from(size - 32).ok()?;
        let mut region = vec![0u8; region_len];
        file.seek(SeekFrom::Start(items_start)).ok()?;
        if file.read_exact(&mut region).is_err() {
            return None;
        }
        let mut tags = PlainTags::default();
        let mut position = 0usize;
        for _ in 0..item_count.min(4096) {
            if position + 8 > region.len() {
                break;
            }
            let value_len =
                u32::from_le_bytes(region[position..position + 4].try_into().ok()?) as usize;
            position += 8;
            let key_end = region[position..].iter().position(|&byte| byte == 0)?;
            let key = std::str::from_utf8(&region[position..position + key_end]).ok()?;
            position += key_end + 1;
            if value_len > region.len().saturating_sub(position) {
                break;
            }
            let value = &region[position..position + value_len];
            position += value_len;
            apply_ape_text(&mut tags, key, value);
        }
        return Some(tags);
    }
    None
}

fn apply_ape_text(tags: &mut PlainTags, key: &str, value: &[u8]) {
    let Ok(text) = std::str::from_utf8(value) else {
        return;
    };
    let text = text.split('\0').next().unwrap_or_default().trim();
    if text.is_empty() {
        return;
    }
    match key.to_ascii_lowercase().as_str() {
        "title" => tags.title = Some(text.to_string()),
        "artist" => tags.artist = Some(text.to_string()),
        "album" => tags.album = Some(text.to_string()),
        "album artist" | "albumartist" => tags.album_artist = Some(text.to_string()),
        "genre" => tags.genre = Some(text.to_string()),
        "track" | "tracknumber" => {
            tags.track_no = text
                .split('/')
                .next()
                .and_then(|part| part.trim().parse().ok());
        }
        "disc" | "discnumber" => {
            tags.disc_no = text
                .split('/')
                .next()
                .and_then(|part| part.trim().parse().ok());
        }
        "year" | "date" => {
            tags.year = text
                .get(..4)
                .and_then(|part| part.parse().ok())
                .or_else(|| text.parse().ok());
        }
        _ => {}
    }
}

fn read_caf_track(path: &Path, options: ScanOptions, sidecars: &mut SidecarCache) -> Option<Track> {
    let info = parse_caf_header(path)?;
    basic_track(
        path,
        options,
        sidecars,
        info.codec,
        info.duration_ms,
        info.bitrate,
        Some(info.sample_rate),
        Some(info.channels),
        info.tags,
    )
}

fn read_wave_container_track(
    path: &Path,
    options: ScanOptions,
    sidecars: &mut SidecarCache,
) -> Option<Track> {
    let reader = WaveReader::open(path).ok()?;
    let duration_ms = reader.duration_ms();
    let file_len = std::fs::metadata(path).ok()?.len();
    let bitrate = (duration_ms > 0)
        .then(|| u32::try_from(file_len.saturating_mul(8) / duration_ms).ok())
        .flatten();
    basic_track(
        path,
        options,
        sidecars,
        "Wav",
        duration_ms,
        bitrate,
        Some(reader.sample_rate()),
        u32::try_from(reader.source_channels()).ok(),
        PlainTags::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn basic_track(
    path: &Path,
    options: ScanOptions,
    sidecars: &mut SidecarCache,
    codec: &str,
    duration_ms: u64,
    bitrate: Option<u32>,
    sample_rate: Option<u32>,
    channels: Option<u32>,
    tags: PlainTags,
) -> Option<Track> {
    let metadata = std::fs::metadata(path).ok()?;
    let fallback_title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Unknown")
        .to_string();
    let title = tags
        .title
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback_title);
    let album = album_with_directory_convention(tags.album.unwrap_or_default(), path);
    let cover_path = sidecar_cover_if(path, options, sidecars);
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
        artist: tags.artist.unwrap_or_default(),
        album,
        album_artist: tags.album_artist,
        track_no: tags.track_no,
        disc_no: tags.disc_no,
        year: tags.year,
        genre: tags.genre,
        duration_ms,
        bitrate,
        sample_rate,
        channels,
        codec: Some(codec.to_string()),
        cover_path,
        size: metadata.len(),
        mtime,
        replaygain_track_gain: None,
        replaygain_track_peak: None,
        replaygain_album_gain: None,
        replaygain_album_peak: None,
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

struct CafHeaderInfo {
    sample_rate: u32,
    channels: u32,
    codec: &'static str,
    duration_ms: u64,
    bitrate: Option<u32>,
    tags: PlainTags,
}

fn parse_caf_header(path: &Path) -> Option<CafHeaderInfo> {
    const MAX_CHUNKS: usize = 4096;
    const MAX_INFO_BYTES: u64 = 1024 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 8 {
        return None;
    }
    let mut header = [0u8; 8];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"caff" || u16::from_be_bytes([header[4], header[5]]) != 1 {
        return None;
    }
    let mut position = 8u64;
    let mut chunks = 0usize;
    let mut desc = None;
    let mut data_len = None;
    let mut valid_frames = None;
    let mut info_payload = None;
    while position + 12 <= file_len {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return None;
        }
        file.seek(SeekFrom::Start(position)).ok()?;
        let mut chunk = [0u8; 12];
        file.read_exact(&mut chunk).ok()?;
        let size = i64::from_be_bytes(chunk[4..12].try_into().ok()?);
        let id = [chunk[0], chunk[1], chunk[2], chunk[3]];
        if size < -1 {
            return None;
        }
        let payload_start = position.checked_add(12)?;
        let chunk_len = if size == -1 {
            if &id != b"data" {
                return None;
            }
            file_len.checked_sub(payload_start)?
        } else {
            u64::try_from(size).ok()?
        };
        let payload_end = payload_start.checked_add(chunk_len)?;
        if payload_end > file_len {
            return None;
        }
        match &id {
            b"desc" => {
                if chunk_len != 32 || desc.is_some() {
                    return None;
                }
                let mut bytes = [0u8; 32];
                file.read_exact(&mut bytes).ok()?;
                let sample_rate = f64::from_be_bytes(bytes[0..8].try_into().ok()?);
                if !sample_rate.is_finite()
                    || sample_rate <= 0.0
                    || sample_rate > f64::from(u32::MAX)
                {
                    return None;
                }
                let format_id = [bytes[8], bytes[9], bytes[10], bytes[11]];
                let bytes_per_packet = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
                let frames_per_packet = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
                let channels = u32::from_be_bytes(bytes[24..28].try_into().ok()?);
                desc = Some((
                    sample_rate,
                    format_id,
                    bytes_per_packet,
                    frames_per_packet,
                    channels,
                ));
            }
            b"data" => {
                if data_len.is_some() || chunk_len < 4 {
                    return None;
                }
                data_len = Some(chunk_len - 4);
                if size == -1 {
                    break;
                }
            }
            b"pakt" => {
                if chunk_len < 24 {
                    return None;
                }
                let mut bytes = [0u8; 24];
                file.read_exact(&mut bytes).ok()?;
                let packets = i64::from_be_bytes(bytes[0..8].try_into().ok()?);
                let frames = i64::from_be_bytes(bytes[8..16].try_into().ok()?);
                if packets < 0 || frames < 0 {
                    return None;
                }
                valid_frames = Some(frames as u64);
            }
            b"info" if chunk_len <= MAX_INFO_BYTES => {
                let mut bytes = vec![0u8; chunk_len as usize];
                file.read_exact(&mut bytes).ok()?;
                info_payload = Some(bytes);
            }
            _ => {}
        }
        position = payload_end;
    }
    let (sample_rate, format_id, bytes_per_packet, frames_per_packet, channels) = desc?;
    if channels == 0 || channels > 32 {
        return None;
    }
    let sample_rate = sample_rate.round();
    if sample_rate < 1.0 || sample_rate > f64::from(u32::MAX) {
        return None;
    }
    let sample_rate = sample_rate as u32;
    let codec = match &format_id {
        b"lpcm" => "PCM",
        b"alac" => "ALAC",
        b"flac" => "FLAC",
        b"aac " => "AAC",
        b".mp3" => "MP3",
        b"opus" => "Opus",
        _ => "CAF",
    };
    let total_frames = match &format_id {
        b"lpcm" => {
            if bytes_per_packet == 0 || frames_per_packet == 0 {
                return None;
            }
            let bytes = data_len?;
            if bytes % u64::from(bytes_per_packet) != 0 {
                return None;
            }
            (bytes / u64::from(bytes_per_packet)).checked_mul(u64::from(frames_per_packet))?
        }
        _ => valid_frames?,
    };
    let duration_ms = total_frames
        .checked_mul(1000)?
        .checked_div(u64::from(sample_rate))?;
    let bitrate = (duration_ms > 0)
        .then(|| u32::try_from(file_len.saturating_mul(8) / duration_ms).ok())
        .flatten();
    let tags = info_payload
        .as_deref()
        .map(parse_caf_info)
        .unwrap_or_default();
    Some(CafHeaderInfo {
        sample_rate,
        channels,
        codec,
        duration_ms,
        bitrate,
        tags,
    })
}

fn parse_caf_info(payload: &[u8]) -> PlainTags {
    fn cstring<'a>(payload: &'a [u8], position: &mut usize) -> Option<&'a str> {
        let rest = payload.get(*position..)?;
        let end = rest.iter().position(|&byte| byte == 0)?;
        *position += end + 1;
        std::str::from_utf8(&rest[..end]).ok()
    }
    let mut tags = PlainTags::default();
    if payload.len() < 4 {
        return tags;
    }
    let count = u32::from_be_bytes(payload[0..4].try_into().unwrap());
    let mut position = 4usize;
    for _ in 0..count.min(1024) {
        let Some(key) = cstring(payload, &mut position) else {
            break;
        };
        let Some(value) = cstring(payload, &mut position) else {
            break;
        };
        match key.to_ascii_lowercase().as_str() {
            "title" => tags.title = Some(value.to_string()),
            "artist" => tags.artist = Some(value.to_string()),
            "album" => tags.album = Some(value.to_string()),
            "album_artist" | "albumartist" => tags.album_artist = Some(value.to_string()),
            "genre" => tags.genre = Some(value.to_string()),
            "track" | "tracknumber" => {
                tags.track_no = value
                    .split('/')
                    .next()
                    .and_then(|part| part.trim().parse().ok());
            }
            "disc" | "discnumber" => {
                tags.disc_no = value
                    .split('/')
                    .next()
                    .and_then(|part| part.trim().parse().ok());
            }
            "year" | "date" => {
                tags.year = value.get(..4).and_then(|part| part.parse().ok());
            }
            _ => {}
        }
    }
    tags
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
    fn tta_is_indexed_as_lossless_mono_stereo_or_multichannel() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for (name, rate, channels, duration_ms) in [
            ("tta_22k_16b_stereo.tta", 22_050u32, 2u32, 1_200u64),
            ("tta_48k_24b_mono.tta", 48_000, 1, 500),
            ("tta_51_48k_16b.tta", 48_000, 6, 100),
        ] {
            let track = read_track(
                &fixture_root.join("audio_test").join(name),
                ScanOptions::default(),
            )
            .unwrap_or_else(|| panic!("{name} track"));
            assert_eq!(track.codec.as_deref(), Some("TTA"), "{name}");
            assert_eq!(track.sample_rate, Some(rate), "{name}");
            assert_eq!(track.channels, Some(channels), "{name}");
            assert_eq!(track.duration_ms, duration_ms, "{name}");
            assert!(track.bitrate.unwrap_or(0) > 0, "{name}");
            assert!(crate::variant::is_lossless(&track), "{name}");
        }
        assert!(crate::scan::is_audio(Path::new("song.tta")));
    }

    fn apev2_text_tag(items: &[(&str, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (key, value) in items {
            bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
            bytes.extend_from_slice(key.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(value.as_bytes());
        }
        let size = (bytes.len() + 32) as u32;
        bytes.extend_from_slice(b"APETAGEX");
        bytes.extend_from_slice(&2000u32.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&(items.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 8]);
        bytes
    }

    #[test]
    fn tta_reads_id3v2_and_apev2_tags() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audio_test/tta_48k_24b_mono.tta");
        let base = std::fs::read(&fixture).unwrap();
        let directory =
            std::env::temp_dir().join(format!("v1vid-tta-scan-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tagged.tta");

        let mut id3 = id3::Tag::new();
        id3.set_title("ID3 Title");
        id3.set_artist("ID3 Artist");
        id3.set_album("ID3 Album");
        id3.set_track(3);
        id3.set_disc(2);
        id3.set_year(2024);
        let mut bytes = Vec::new();
        id3.write_to(&mut bytes, id3::Version::Id3v24).unwrap();
        bytes.extend_from_slice(&base);
        bytes.extend_from_slice(&apev2_text_tag(&[
            ("Artist", "APE Artist"),
            ("Album Artist", "APE Album Artist"),
            ("Genre", "Electronic"),
            ("Year", "2025"),
        ]));
        let mut id3v1 = b"TAG".to_vec();
        id3v1.resize(128, 0);
        bytes.extend_from_slice(&id3v1);
        std::fs::write(&path, bytes).unwrap();

        let track = read_track(&path, ScanOptions::default()).expect("tagged TTA track");
        assert_eq!(track.title, "ID3 Title");
        assert_eq!(track.artist, "APE Artist");
        assert_eq!(track.album, "ID3 Album");
        assert_eq!(track.album_artist.as_deref(), Some("APE Album Artist"));
        assert_eq!(track.genre.as_deref(), Some("Electronic"));
        assert_eq!(track.track_no, Some(3));
        assert_eq!(track.disc_no, Some(2));
        assert_eq!(track.year, Some(2025));
        assert_eq!(track.codec.as_deref(), Some("TTA"));
        assert_eq!(track.channels, Some(1));
        assert_eq!(track.sample_rate, Some(48_000));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn shorten_is_indexed_as_lossless() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for (name, rate, channels, duration_ms) in [
            ("shn_44k_16b_stereo.shn", 44_100u32, 2u32, 279u64),
            ("shn_48k_16b_mono_qlpc.shn", 48_000, 1, 26),
            ("shn_22k_8b_mono.shn", 22_050, 1, 27),
            ("shn_44k_16b_aiff_mono.shn", 44_100, 1, 11),
        ] {
            let track = read_track(
                &fixture_root.join("audio_test").join(name),
                ScanOptions::default(),
            )
            .unwrap_or_else(|| panic!("{name} track"));
            assert_eq!(track.codec.as_deref(), Some("SHN"), "{name}");
            assert_eq!(track.sample_rate, Some(rate), "{name}");
            assert_eq!(track.channels, Some(channels), "{name}");
            assert_eq!(track.duration_ms, duration_ms, "{name}");
            assert!(track.bitrate.unwrap_or(0) > 0, "{name}");
            assert!(crate::variant::is_lossless(&track), "{name}");
        }
        assert!(crate::scan::is_audio(Path::new("song.shn")));
    }

    #[test]
    fn shorten_reads_id3v2_prefix_and_apev2_tags() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audio_test/shn_22k_8b_mono.shn");
        let base = std::fs::read(&fixture).unwrap();
        let directory =
            std::env::temp_dir().join(format!("v1vid-shn-scan-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tagged.shn");

        let mut id3 = id3::Tag::new();
        id3.set_title("SHN Title");
        id3.set_artist("SHN Artist");
        id3.set_album("SHN Album");
        id3.set_track(4);
        id3.set_disc(2);
        id3.set_year(2023);
        let mut bytes = Vec::new();
        id3.write_to(&mut bytes, id3::Version::Id3v24).unwrap();
        bytes.extend_from_slice(&base);
        bytes.extend_from_slice(&apev2_text_tag(&[
            ("Artist", "APE Artist"),
            ("Album Artist", "APE Album Artist"),
            ("Genre", "Folk"),
            ("Year", "2026"),
        ]));
        let mut id3v1 = b"TAG".to_vec();
        id3v1.resize(128, 0);
        bytes.extend_from_slice(&id3v1);
        std::fs::write(&path, bytes).unwrap();

        let track = read_track(&path, ScanOptions::default()).expect("tagged SHN track");
        assert_eq!(track.title, "SHN Title");
        assert_eq!(track.artist, "APE Artist");
        assert_eq!(track.album, "SHN Album");
        assert_eq!(track.album_artist.as_deref(), Some("APE Album Artist"));
        assert_eq!(track.genre.as_deref(), Some("Folk"));
        assert_eq!(track.track_no, Some(4));
        assert_eq!(track.disc_no, Some(2));
        assert_eq!(track.year, Some(2026));
        assert_eq!(track.codec.as_deref(), Some("SHN"));
        assert_eq!(track.sample_rate, Some(22_050));
        assert_eq!(track.channels, Some(1));
        assert_eq!(track.duration_ms, 27);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn caf_and_special_wave_containers_are_indexed() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let caf_lpcm = read_track(
            &fixture_root.join("audio_test/caf_lpcm_51_48k_24b.caf"),
            ScanOptions::default(),
        )
        .expect("CAF LPCM track");
        assert_eq!(caf_lpcm.codec.as_deref(), Some("PCM"));
        assert_eq!(caf_lpcm.sample_rate, Some(48_000));
        assert_eq!(caf_lpcm.channels, Some(6));
        assert_eq!(caf_lpcm.duration_ms, 100);
        assert!(crate::variant::is_lossless(&caf_lpcm));

        let caf_alac = read_track(
            &fixture_root.join("audio_test/caf_alac_96k_24b_stereo.caf"),
            ScanOptions::default(),
        )
        .expect("CAF ALAC track");
        assert_eq!(caf_alac.codec.as_deref(), Some("ALAC"));
        assert_eq!(caf_alac.sample_rate, Some(96_000));
        assert_eq!(caf_alac.channels, Some(2));
        assert_eq!(caf_alac.duration_ms, 100);
        assert!(crate::variant::is_lossless(&caf_alac));

        for (name, codec, channels, duration_ms) in [
            ("caf_aac_48k_stereo.caf", "AAC", 2, 400),
            ("caf_mp3_48k_stereo.caf", "MP3", 2, 400),
            ("caf_opus_48k_stereo.caf", "Opus", 2, 400),
            ("caf_opus_51_48k.caf", "Opus", 6, 250),
        ] {
            let caf = read_track(
                &fixture_root.join("audio_test").join(name),
                ScanOptions::default(),
            )
            .expect("CAF lossy track");
            assert_eq!(caf.codec.as_deref(), Some(codec), "{name}");
            assert_eq!(caf.sample_rate, Some(48_000), "{name}");
            assert_eq!(caf.channels, Some(channels), "{name}");
            assert_eq!(caf.duration_ms, duration_ms, "{name}");
            assert!(!crate::variant::is_lossless(&caf), "{name}");
        }

        let dsd_wv = read_track(
            &fixture_root.join("audio_test/dsd64_tone.wv"),
            ScanOptions::default(),
        )
        .expect("DSD WavPack track");
        assert_eq!(dsd_wv.codec.as_deref(), Some("DSD"));
        assert_eq!(dsd_wv.sample_rate, Some(2_822_400));
        assert_eq!(dsd_wv.channels, Some(2));
        assert_eq!(dsd_wv.duration_ms, 58);
        assert!(crate::variant::is_dsd(&dsd_wv));
        assert!(crate::variant::is_lossless(&dsd_wv));

        let dsd_mc = read_track(
            &fixture_root.join("audio_test/dsd64_51.wv"),
            ScanOptions::default(),
        )
        .expect("multichannel DSD WavPack track");
        assert_eq!(dsd_mc.codec.as_deref(), Some("DSD"));
        assert_eq!(dsd_mc.sample_rate, Some(2_822_400));
        assert_eq!(dsd_mc.channels, Some(6));
        assert_eq!(dsd_mc.duration_ms, 11);
        assert!(crate::variant::is_dsd(&dsd_mc));
        assert!(crate::variant::is_lossless(&dsd_mc));

        for extension in ["caf", "w64", "rf64", "bw64"] {
            assert!(crate::scan::is_audio(Path::new(&format!(
                "song.{extension}"
            ))));
        }

        let directory =
            std::env::temp_dir().join(format!("v1vid-scan-wave-p1-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let channels = 2u16;
        let rate = 48_000u32;
        let bits = 16u16;
        let frames = 480u32;
        let data = vec![0u8; frames as usize * usize::from(channels) * 2];
        let fmt = {
            let mut value = Vec::new();
            value.extend_from_slice(&1u16.to_le_bytes());
            value.extend_from_slice(&channels.to_le_bytes());
            value.extend_from_slice(&rate.to_le_bytes());
            value.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
            value.extend_from_slice(&(channels * 2).to_le_bytes());
            value.extend_from_slice(&bits.to_le_bytes());
            value
        };
        let mut rf64 = Vec::new();
        rf64.extend_from_slice(b"RF64");
        rf64.extend_from_slice(&u32::MAX.to_le_bytes());
        rf64.extend_from_slice(b"WAVE");
        rf64.extend_from_slice(b"ds64");
        rf64.extend_from_slice(&28u32.to_le_bytes());
        rf64.extend_from_slice(&0u64.to_le_bytes());
        rf64.extend_from_slice(&(data.len() as u64).to_le_bytes());
        rf64.extend_from_slice(&u64::from(frames).to_le_bytes());
        rf64.extend_from_slice(&0u32.to_le_bytes());
        rf64.extend_from_slice(b"fmt ");
        rf64.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        rf64.extend_from_slice(&fmt);
        rf64.extend_from_slice(b"data");
        rf64.extend_from_slice(&u32::MAX.to_le_bytes());
        rf64.extend_from_slice(&data);
        let riff_size = (rf64.len() - 8) as u64;
        rf64[20..28].copy_from_slice(&riff_size.to_le_bytes());
        let rf64_path = directory.join("test.rf64");
        std::fs::write(&rf64_path, rf64).unwrap();
        let track = read_track(&rf64_path, ScanOptions::default()).expect("RF64 track");
        assert_eq!(track.codec.as_deref(), Some("Wav"));
        assert_eq!(track.sample_rate, Some(rate));
        assert_eq!(track.channels, Some(u32::from(channels)));
        assert_eq!(track.duration_ms, 10);
        assert!(crate::variant::is_lossless(&track));

        const RIFF: [u8; 16] = [
            0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1,
            0x00, 0x00,
        ];
        const WAVE: [u8; 16] = [
            0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e,
            0xdb, 0x8a,
        ];
        const FMT: [u8; 16] = [
            0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e,
            0xdb, 0x8a,
        ];
        const DATA: [u8; 16] = [
            0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e,
            0xdb, 0x8a,
        ];
        let mut w64 = Vec::new();
        w64.extend_from_slice(&RIFF);
        w64.extend_from_slice(&0u64.to_le_bytes());
        w64.extend_from_slice(&WAVE);
        w64.extend_from_slice(&FMT);
        w64.extend_from_slice(&(24u64 + fmt.len() as u64).to_le_bytes());
        w64.extend_from_slice(&fmt);
        w64.extend_from_slice(&DATA);
        w64.extend_from_slice(&(24u64 + data.len() as u64).to_le_bytes());
        w64.extend_from_slice(&data);
        let total = w64.len() as u64;
        w64[16..24].copy_from_slice(&total.to_le_bytes());
        let w64_path = directory.join("test.w64");
        std::fs::write(&w64_path, w64).unwrap();
        let track = read_track(&w64_path, ScanOptions::default()).expect("Wave64 track");
        assert_eq!(track.codec.as_deref(), Some("Wav"));
        assert_eq!(track.sample_rate, Some(rate));
        assert_eq!(track.channels, Some(u32::from(channels)));
        assert_eq!(track.duration_ms, 10);
        assert!(crate::variant::is_lossless(&track));
        let _ = std::fs::remove_dir_all(&directory);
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
