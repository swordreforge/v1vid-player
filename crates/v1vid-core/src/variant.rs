//! Logical song identity across quality variants.
//!
//! The library keeps every physical file as its own `tracks` row, because the
//! path is what playback, analysis and playlists actually point at. A song
//! that exists as both FLAC and MP3 is therefore two rows with the same tags.
//! The helpers here group those rows for display and queue creation and rank
//! them so the lossless / higher-bitrate file wins by default.

use std::collections::HashMap;

use crate::model::Track;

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
        Self {
            title: normalize(&track.title),
            artist: normalize(&track.artist),
            album: normalize(&track.album),
        }
    }
}

fn normalize(value: &str) -> String {
    value
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the track is a DSD/DSF/DFF stream.
pub fn is_dsd(track: &Track) -> bool {
    let codec = track
        .codec
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    codec.contains("dsd") || has_extension(track, &["dsf", "dff"])
}

/// Whether the track uses a lossless codec.
///
/// The scan layer stores lofty's container file type (`Flac`, `Mpeg`, `Mp4`,
/// …), so an `.m4a` can be ALAC or AAC. High-bitrate MP4 is treated as
/// lossless-ish only as a ranking hint; the user can always switch manually.
pub fn is_lossless(track: &Track) -> bool {
    let codec = track
        .codec
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    codec.contains("dsd")
        || codec.contains("flac")
        || codec.contains("wavpack")
        || codec.contains("ape")
        || codec.contains("wav")
        || codec.contains("aiff")
        || codec.contains("alac")
        || codec.contains("pcm")
        || has_extension(
            track,
            &["flac", "wv", "ape", "wav", "aif", "aiff", "dsf", "dff"],
        )
        || ((codec.contains("mp4") || has_extension(track, &["m4a", "mp4"]))
            && track.bitrate.unwrap_or(0) >= 500)
}

fn has_extension(track: &Track, extensions: &[&str]) -> bool {
    std::path::Path::new(&track.path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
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

pub fn quality_rank(track: &Track) -> QualityRank {
    let tier = if is_dsd(track) {
        3
    } else if is_lossless(track) {
        2
    } else if track.codec.is_some() || track.sample_rate.is_some() || track.bitrate.is_some() {
        1
    } else {
        0
    };

    QualityRank {
        tier,
        bitrate: track.bitrate.unwrap_or(0),
        sample_rate: track.sample_rate.unwrap_or(0),
        channels: track.channels.unwrap_or(0),
        size: track.size,
    }
}

/// The best variant in an unordered set. Ties keep the first one.
pub fn best_variant<'a>(tracks: impl IntoIterator<Item = &'a Track>) -> Option<&'a Track> {
    let mut best: Option<&Track> = None;
    for track in tracks {
        if best.is_none_or(|current| quality_rank(track) > quality_rank(current)) {
            best = Some(track);
        }
    }
    best
}

/// Collapse variants of the same logical song, keeping the first occurrence's
/// position and the best quality file within each group.
pub fn dedupe_tracks(tracks: Vec<Track>) -> Vec<Track> {
    let mut order: Vec<SongKey> = Vec::new();
    let mut best: HashMap<SongKey, Track> = HashMap::new();

    for track in tracks {
        let key = SongKey::from_track(&track);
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

    order
        .into_iter()
        .filter_map(|key| best.remove(&key))
        .collect()
}

/// Compact quality label for display, e.g. `FLAC 44.1k 1014k`.
pub fn quality_label(track: &Track) -> String {
    let mut label = codec_label(track);

    if let Some(sample_rate) = track.sample_rate.filter(|rate| *rate > 0) {
        label.push(' ');
        label.push_str(&sample_rate_label(sample_rate));
    }

    if let Some(bitrate) = track.bitrate.filter(|rate| *rate > 0) {
        label.push(' ');
        label.push_str(&format!("{}k", bitrate / 1000));
    }

    label
}

fn codec_label(track: &Track) -> String {
    let raw = track.codec.as_deref().unwrap_or("").trim();
    if raw.is_empty() {
        return std::path::Path::new(&track.path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_uppercase)
            .filter(|extension| !extension.is_empty())
            .unwrap_or_else(|| "未知".to_string());
    }

    match raw.to_ascii_lowercase().as_str() {
        "flac" => "FLAC".to_string(),
        "mpeg" | "mp3" => "MP3".to_string(),
        "mp4" | "m4a" => "M4A".to_string(),
        "aac" => "AAC".to_string(),
        "opus" => "OPUS".to_string(),
        "ogg" | "vorbis" => "OGG".to_string(),
        "wavpack" | "wv" => "WV".to_string(),
        "ape" => "APE".to_string(),
        "wav" => "WAV".to_string(),
        "aiff" => "AIFF".to_string(),
        "dsd" => "DSD".to_string(),
        "alac" => "ALAC".to_string(),
        _ => raw.to_ascii_uppercase(),
    }
}

fn sample_rate_label(rate: u32) -> String {
    if rate >= 1_000_000 {
        format!("{:.1}M", rate as f32 / 1_000_000.0)
    } else {
        let khz = rate as f32 / 1000.0;
        if (khz - khz.round()).abs() < 0.05 {
            format!("{}k", khz.round() as u32)
        } else {
            format!("{khz:.1}k")
        }
    }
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
        let mp3 = track("/a.mp3", "Mpeg", Some(320_000), Some(44_100));
        let flac = track("/a.flac", "Flac", Some(900_000), Some(44_100));
        let hi_res = track("/a-hires.flac", "Flac", Some(2_300_000), Some(96_000));

        assert_eq!(best_variant([&mp3, &flac]).unwrap().path, "/a.flac");
        assert_eq!(
            best_variant([&flac, &hi_res]).unwrap().path,
            "/a-hires.flac"
        );
        assert!(quality_rank(&hi_res) > quality_rank(&flac));
        assert!(quality_rank(&flac) > quality_rank(&mp3));
    }

    #[test]
    fn dedupe_keeps_first_position_and_best_quality() {
        let tracks = vec![
            track("/a.mp3", "Mpeg", Some(320_000), Some(44_100)),
            Track {
                title: "Other".into(),
                ..track("/b.flac", "Flac", Some(800_000), Some(48_000))
            },
            track("/a.flac", "Flac", Some(950_000), Some(44_100)),
        ];

        let deduped = dedupe_tracks(tracks);
        let paths: Vec<&str> = deduped.iter().map(|track| track.path.as_str()).collect();
        assert_eq!(paths, ["/a.flac", "/b.flac"]);
    }

    #[test]
    fn quality_label_names_codec_and_rates() {
        let track = track("/a.flac", "Flac", Some(1_014_000), Some(44_100));
        assert_eq!(quality_label(&track), "FLAC 44.1k 1014k");
    }
}
