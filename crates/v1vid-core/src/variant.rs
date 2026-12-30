//! Logical song identity across quality variants.
//!
//! The library keeps every physical file as its own `tracks` row, because the
//! path is what playback, analysis and playlists actually point at. A song
//! that exists as both FLAC and MP3 is therefore two rows with the same tags.
//! The helpers here group those rows for display and queue creation and rank
//! them so the lossless / higher-bitrate file wins by default.

use std::collections::HashMap;

use crate::model::Track;

/// Fields needed to classify and label a track's audio quality. Implemented
/// for full `Track` rows and for borrowed `LibrarySnapshot` rows so UI code
/// does not have to reconstruct `Track` values just to render quality chips.
pub trait TrackInfo {
    fn path(&self) -> &str;
    fn codec(&self) -> Option<&str>;
    fn bitrate(&self) -> Option<u32>;
    fn sample_rate(&self) -> Option<u32>;
    fn channels(&self) -> Option<u32>;
    fn size(&self) -> u64;
    fn duration_ms(&self) -> u64;
}

impl TrackInfo for Track {
    fn path(&self) -> &str {
        &self.path
    }

    fn codec(&self) -> Option<&str> {
        self.codec.as_deref()
    }

    fn bitrate(&self) -> Option<u32> {
        self.bitrate
    }

    fn sample_rate(&self) -> Option<u32> {
        self.sample_rate
    }

    fn channels(&self) -> Option<u32> {
        self.channels
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn duration_ms(&self) -> u64 {
        self.duration_ms
    }
}

/// Normalized metadata that identifies one logical song across qualities.
///
/// Deliberately conservative: only fields that describe the recording and are
/// normally identical between two rips of the same song. The path, codec and
/// audio properties are not part of the key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SongKey {
    pub title: String,
    pub artist: String,
    pub album: String,
}

impl SongKey {
    pub fn from_track(track: &Track) -> Self {
        Self::from_fields(&track.title, &track.artist, &track.album)
    }

    pub fn from_fields(title: &str, artist: &str, album: &str) -> Self {
        Self {
            title: normalize(title),
            artist: normalize(artist),
            album: normalize(album),
        }
    }
}

fn normalize(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    for word in value.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.extend(word.chars().flat_map(char::to_lowercase));
    }
    normalized
}

/// Whether the track is a DSD/DSF/DFF stream.
pub fn is_dsd<T: TrackInfo + ?Sized>(track: &T) -> bool {
    let codec = track.codec().unwrap_or_default().to_ascii_lowercase();
    codec.contains("dsd") || has_extension(track, &["dsf", "dff"])
}

/// Bitrate floor (kbps, the unit `lofty` and the DSD scan path store) above
/// which an MP4/M4A container is treated as lossless-ish. The container does
/// not say ALAC vs AAC, so this is a ranking hint only; the user can always
/// switch manually.
const MP4_LOSSLESS_HINT_KBPS: u32 = 500;

/// Whether the track uses a lossless codec.
///
/// The scan layer stores lofty's container file type (`Flac`, `Mpeg`, `Mp4`,
/// …), so an `.m4a` can be ALAC or AAC. High-bitrate MP4 is treated as
/// lossless-ish only as a ranking hint; the user can always switch manually.
pub fn is_lossless<T: TrackInfo + ?Sized>(track: &T) -> bool {
    let codec = track.codec().unwrap_or_default().to_ascii_lowercase();
    codec.contains("dsd")
        || codec.contains("flac")
        || codec.contains("wavpack")
        || codec.contains("ape")
        || codec.contains("tta")
        || codec.contains("shn")
        || codec.contains("shorten")
        || codec.contains("wav")
        || codec.contains("aiff")
        || codec.contains("alac")
        || codec.contains("pcm")
        || has_extension(
            track,
            &[
                "flac", "wv", "ape", "tta", "shn", "wav", "aif", "aiff", "dsf", "dff", "w64",
                "rf64", "bw64",
            ],
        )
        || ((codec.contains("mp4") || has_extension(track, &["m4a", "mp4"]))
            && track.bitrate().unwrap_or(0) >= MP4_LOSSLESS_HINT_KBPS)
}

fn has_extension<T: TrackInfo + ?Sized>(track: &T, extensions: &[&str]) -> bool {
    std::path::Path::new(track.path())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

/// How the default quality variant is chosen when a logical song has several
/// files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QualityPreference {
    /// Prefer lossless (with DSD above ordinary lossless), then bitrate,
    /// sample rate, channel count and file size.
    #[default]
    LosslessFirst,
    /// Prefer the highest bitrate first, then lossless/efficiency and the
    /// remaining properties.
    BitrateFirst,
}

impl QualityPreference {
    pub fn as_str(self) -> &'static str {
        match self {
            QualityPreference::LosslessFirst => "lossless",
            QualityPreference::BitrateFirst => "bitrate",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "lossless" => Some(QualityPreference::LosslessFirst),
            "bitrate" => Some(QualityPreference::BitrateFirst),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        match self {
            QualityPreference::LosslessFirst => QualityPreference::BitrateFirst,
            QualityPreference::BitrateFirst => QualityPreference::LosslessFirst,
        }
    }
}

/// Ordering key for the default quality choice. Larger is better: lossless
/// (and DSD above ordinary lossless) first, then bitrate, sample rate,
/// channel count and file size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct QualityRank {
    pub tier: u8,
    pub bitrate: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub size: u64,
}

fn rank_parts<T: TrackInfo + ?Sized>(track: &T) -> (u8, u32, u32, u32, u64) {
    let tier = if is_dsd(track) {
        3
    } else if is_lossless(track) {
        2
    } else if track.codec().is_some() || track.sample_rate().is_some() || track.bitrate().is_some()
    {
        1
    } else {
        0
    };

    (
        tier,
        track.bitrate().unwrap_or(0),
        track.sample_rate().unwrap_or(0),
        track.channels().unwrap_or(0),
        track.size(),
    )
}

pub fn quality_rank<T: TrackInfo + ?Sized>(track: &T) -> QualityRank {
    let (tier, bitrate, sample_rate, channels, size) = rank_parts(track);
    QualityRank {
        tier,
        bitrate,
        sample_rate,
        channels,
        size,
    }
}

/// Compare two files under the selected preference. Larger means better.
pub fn compare_quality<T: TrackInfo + ?Sized>(
    left: &T,
    right: &T,
    preference: QualityPreference,
) -> std::cmp::Ordering {
    let (left_tier, left_bitrate, left_rate, left_channels, left_size) = rank_parts(left);
    let (right_tier, right_bitrate, right_rate, right_channels, right_size) = rank_parts(right);

    match preference {
        QualityPreference::LosslessFirst => {
            (left_tier, left_bitrate, left_rate, left_channels, left_size).cmp(&(
                right_tier,
                right_bitrate,
                right_rate,
                right_channels,
                right_size,
            ))
        }
        QualityPreference::BitrateFirst => {
            (left_bitrate, left_tier, left_rate, left_channels, left_size).cmp(&(
                right_bitrate,
                right_tier,
                right_rate,
                right_channels,
                right_size,
            ))
        }
    }
}

/// The best variant in an unordered set using the default preference. Ties
/// keep the first one.
pub fn best_variant<'a>(tracks: impl IntoIterator<Item = &'a Track>) -> Option<&'a Track> {
    best_variant_with(tracks, QualityPreference::LosslessFirst)
}

/// The best variant under an explicit preference. Ties keep the first one.
pub fn best_variant_with<'a>(
    tracks: impl IntoIterator<Item = &'a Track>,
    preference: QualityPreference,
) -> Option<&'a Track> {
    best_variant_with_info(tracks, preference)
}

/// Best variant over any iterator yielding references to `TrackInfo` values.
pub fn best_variant_with_info<'a, T: TrackInfo + ?Sized>(
    tracks: impl IntoIterator<Item = &'a T>,
    preference: QualityPreference,
) -> Option<&'a T> {
    let mut best: Option<&'a T> = None;
    for track in tracks {
        if best.is_none_or(|current| {
            compare_quality(track, current, preference) == std::cmp::Ordering::Greater
        }) {
            best = Some(track);
        }
    }
    best
}

/// Collapse variants of the same logical song, keeping the first occurrence's
/// position and the best quality file within each group.
pub fn dedupe_tracks(tracks: Vec<Track>) -> Vec<Track> {
    dedupe_tracks_with_index(tracks, 0).0
}

/// Collapse variants like [`dedupe_tracks`] and map `selected_index` onto the
/// surviving slot of the same logical song. The lookup compares the cached
/// keys kept in the order list, so the queue is not normalized a second time.
pub fn dedupe_tracks_with_index(tracks: Vec<Track>, selected_index: usize) -> (Vec<Track>, usize) {
    let capacity = tracks.len();
    let mut order: Vec<SongKey> = Vec::with_capacity(capacity);
    let mut best: HashMap<SongKey, Track> = HashMap::with_capacity(capacity);
    let mut selected_key: Option<SongKey> = None;

    for (index, track) in tracks.into_iter().enumerate() {
        let key = SongKey::from_track(&track);
        if index == selected_index {
            selected_key = Some(key.clone());
        }
        match best.get(&key) {
            Some(current) if quality_rank(&track) > quality_rank(current) => {
                best.insert(key, track);
            }
            Some(_) => {}
            None => {
                order.push(key.clone());
                best.insert(key, track);
            }
        }
    }

    let selected_slot = selected_key
        .as_ref()
        .and_then(|key| order.iter().position(|order_key| order_key == key));
    let mut deduped = Vec::with_capacity(best.len());
    for key in order {
        if let Some(track) = best.remove(&key) {
            deduped.push(track);
        }
    }

    let index = selected_slot.unwrap_or_else(|| {
        if deduped.is_empty() {
            0
        } else {
            selected_index.min(deduped.len() - 1)
        }
    });
    (deduped, index)
}

/// Compact quality label for display, e.g. `FLAC 44.1k 1014k`.
///
/// Built directly in one buffer: the album/queue views call this per row and
/// chip, so avoiding temporary `format!` strings keeps redraws allocation-light.
pub fn quality_label<T: TrackInfo + ?Sized>(track: &T) -> String {
    use std::fmt::Write;

    let mut label = String::with_capacity(24);
    let raw = track.codec().unwrap_or("").trim();
    if raw.is_empty() {
        if let Some(extension) = std::path::Path::new(track.path())
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| !extension.is_empty())
        {
            label.extend(extension.chars().map(|ch| ch.to_ascii_uppercase()));
        } else {
            label.push_str("未知");
        }
    } else if let Some(name) = codec_name(raw) {
        label.push_str(name);
    } else {
        label.extend(raw.chars().map(|ch| ch.to_ascii_uppercase()));
    }

    if let Some(sample_rate) = track.sample_rate().filter(|rate| *rate > 0) {
        if sample_rate >= 1_000_000 {
            let _ = write!(label, " {:.1}M", sample_rate as f32 / 1_000_000.0);
        } else {
            let khz = sample_rate as f32 / 1000.0;
            if (khz - khz.round()).abs() < 0.05 {
                let _ = write!(label, " {}k", khz.round() as u32);
            } else {
                let _ = write!(label, " {khz:.1}k");
            }
        }
    }

    if let Some(bitrate) = track.bitrate().filter(|rate| *rate > 0) {
        let _ = write!(label, " {bitrate}k");
    }

    label
}

fn codec_name(raw: &str) -> Option<&'static str> {
    const CODECS: &[(&str, &str)] = &[
        ("flac", "FLAC"),
        ("mpeg", "MP3"),
        ("mp3", "MP3"),
        ("mp4", "M4A"),
        ("m4a", "M4A"),
        ("aac", "AAC"),
        ("opus", "OPUS"),
        ("ogg", "OGG"),
        ("vorbis", "OGG"),
        ("wavpack", "WV"),
        ("wv", "WV"),
        ("ape", "APE"),
        ("tta", "TTA"),
        ("shn", "SHN"),
        ("shorten", "SHN"),
        ("wav", "WAV"),
        ("pcm", "PCM"),
        ("aiff", "AIFF"),
        ("caf", "CAF"),
        ("dsd", "DSD"),
        ("alac", "ALAC"),
    ];

    CODECS
        .iter()
        .find_map(|(key, label)| raw.eq_ignore_ascii_case(key).then_some(*label))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str, codec: &str, bitrate: Option<u32>, sample_rate: Option<u32>) -> Track {
        Track {
            path: path.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            codec: Some(codec.into()),
            bitrate,
            sample_rate,
            ..Track::default()
        }
    }

    #[test]
    fn song_key_normalizes_case_and_whitespace() {
        let a = Track {
            title: "  Hotel   California ".into(),
            artist: "Eagles".into(),
            album: "Hotel California".into(),
            ..Track::default()
        };
        let b = Track {
            title: "hotel california".into(),
            artist: " eagles ".into(),
            album: "HOTEL CALIFORNIA".into(),
            ..Track::default()
        };
        assert_eq!(SongKey::from_track(&a), SongKey::from_track(&b));
    }

    #[test]
    fn lossless_beats_lossy_and_higher_bitrate_wins() {
        let mp3 = track("/a.mp3", "Mpeg", Some(320), Some(44_100));
        let flac = track("/a.flac", "Flac", Some(900), Some(44_100));
        let hi_res = track("/a-hires.flac", "Flac", Some(2300), Some(96_000));

        assert_eq!(best_variant([&mp3, &flac]).unwrap().path, "/a.flac");
        assert_eq!(
            best_variant([&flac, &hi_res]).unwrap().path,
            "/a-hires.flac"
        );
        assert!(quality_rank(&hi_res) > quality_rank(&flac));
        assert!(quality_rank(&flac) > quality_rank(&mp3));
    }

    #[test]
    fn bitrate_preference_orders_by_bitrate_before_lossless() {
        let mp3 = track("/a.mp3", "Mpeg", Some(320), Some(44_100));
        let flac = track("/a.flac", "Flac", Some(200), Some(44_100));

        assert_eq!(
            best_variant_with([&mp3, &flac], QualityPreference::LosslessFirst)
                .unwrap()
                .path,
            "/a.flac"
        );
        assert_eq!(
            best_variant_with([&mp3, &flac], QualityPreference::BitrateFirst)
                .unwrap()
                .path,
            "/a.mp3"
        );
    }

    #[test]
    fn mp4_is_lossless_hint_only_at_high_bitrate() {
        let aac = track("/a.m4a", "Mp4", Some(256), Some(44_100));
        let alac = track("/a-alac.m4a", "Mp4", Some(700), Some(44_100));

        assert!(!is_lossless(&aac));
        assert!(is_lossless(&alac));
    }

    #[test]
    fn dedupe_keeps_first_position_and_best_quality() {
        let tracks = vec![
            track("/a.mp3", "Mpeg", Some(320), Some(44_100)),
            Track {
                title: "Other".into(),
                ..track("/b.flac", "Flac", Some(800), Some(48_000))
            },
            track("/a.flac", "Flac", Some(950), Some(44_100)),
        ];

        let deduped = dedupe_tracks(tracks);
        let paths: Vec<&str> = deduped.iter().map(|track| track.path.as_str()).collect();
        assert_eq!(paths, ["/a.flac", "/b.flac"]);
    }

    #[test]
    fn dedupe_maps_the_selected_variant_to_its_song_slot() {
        let mut first_mp3 = track("/a.mp3", "Mpeg", Some(320), Some(44_100));
        first_mp3.title = "First".into();
        let mut first_flac = track("/a.flac", "Flac", Some(950), Some(44_100));
        first_flac.title = "First".into();
        let mut second = track("/b.flac", "Flac", Some(900), Some(48_000));
        second.title = "Second".into();

        let (deduped, index) =
            dedupe_tracks_with_index(vec![first_mp3, first_flac.clone(), second.clone()], 1);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[index].path, first_flac.path);

        let (deduped, index) = dedupe_tracks_with_index(
            vec![
                {
                    let mut track = track("/a.mp3", "Mpeg", Some(320), Some(44_100));
                    track.title = "First".into();
                    track
                },
                first_flac,
                second,
            ],
            2,
        );
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[index].path, "/b.flac");
    }

    #[test]
    fn quality_label_names_codec_and_rates() {
        let track = track("/a.flac", "Flac", Some(1014), Some(44_100));
        assert_eq!(quality_label(&track), "FLAC 44.1k 1014k");
    }
}
