use serde_json::Value;

use super::{AlbumCandidate, CandidateTrack, itunes_artwork};
use crate::api::dto::MetadataSource;

fn id_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

pub fn parse_search(value: &Value) -> Vec<AlbumCandidate> {
    value
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| {
            let release = item
                .get("releaseDate")
                .and_then(Value::as_str)
                .unwrap_or("");
            AlbumCandidate {
                source: MetadataSource::Itunes,
                id: id_string(item.get("collectionId")),
                album: item
                    .get("collectionName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                artist: item
                    .get("artistName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                track_count: item.get("trackCount").and_then(Value::as_u64).unwrap_or(0) as usize,
                cover: item
                    .get("artworkUrl100")
                    .and_then(Value::as_str)
                    .and_then(itunes_artwork),
                date: release.chars().take(10).collect(),
            }
        })
        .collect()
}

pub fn parse_album(value: &Value) -> Vec<CandidateTrack> {
    value
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("wrapperType").and_then(Value::as_str) == Some("track"))
        .map(|track| CandidateTrack {
            title: track
                .get("trackName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            artist: track
                .get("artistName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            duration_s: track
                .get("trackTimeMillis")
                .and_then(Value::as_f64)
                .map(|ms| (ms / 100.0).round() / 10.0)
                .unwrap_or(0.0),
            track: track
                .get("trackNumber")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            disc: track.get("discNumber").and_then(Value::as_u64).unwrap_or(1) as u32,
        })
        .collect()
}
