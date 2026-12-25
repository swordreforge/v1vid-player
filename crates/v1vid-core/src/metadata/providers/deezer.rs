use serde_json::Value;

use super::{AlbumCandidate, CandidateTrack};
use crate::api::dto::MetadataSource;

fn id_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

fn float(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn uint(value: Option<&Value>) -> usize {
    match value {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0) as usize,
        Some(Value::String(text)) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn parse_search(value: &Value) -> Vec<AlbumCandidate> {
    value
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| AlbumCandidate {
            source: MetadataSource::Deezer,
            id: id_string(item.get("id")),
            album: item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            artist: item
                .get("artist")
                .and_then(|artist| artist.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            track_count: uint(item.get("nb_tracks")),
            cover: item
                .get("cover_xl")
                .or_else(|| item.get("cover_big"))
                .and_then(Value::as_str)
                .map(str::to_string),
            date: String::new(),
        })
        .collect()
}

pub fn parse_album(value: &Value) -> Vec<CandidateTrack> {
    value
        .get("tracks")
        .and_then(|tracks| tracks.get("data"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, track)| CandidateTrack {
            title: track
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            artist: track
                .get("artist")
                .and_then(|artist| artist.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            duration_s: float(track.get("duration")),
            track: if uint(track.get("track_position")) > 0 {
                uint(track.get("track_position")) as u32
            } else {
                (index + 1) as u32
            },
            disc: if uint(track.get("disk_number")) > 0 {
                uint(track.get("disk_number")) as u32
            } else {
                1
            },
        })
        .collect()
}
