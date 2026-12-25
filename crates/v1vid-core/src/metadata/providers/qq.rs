use serde_json::Value;

use super::{AlbumCandidate, CandidateTrack};
use crate::api::dto::MetadataSource;

pub fn parse_search(value: &Value) -> Vec<AlbumCandidate> {
    value
        .get("data")
        .and_then(|data| data.get("album"))
        .and_then(|album| album.get("list"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let mid = item.get("albumMID").and_then(Value::as_str)?.trim();
            if mid.is_empty() {
                return None;
            }
            Some(AlbumCandidate {
                source: MetadataSource::Qq,
                id: mid.to_string(),
                album: item
                    .get("albumName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                artist: item
                    .get("singerName")
                    .or_else(|| item.get("singer_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                track_count: item.get("song_count").and_then(Value::as_u64).unwrap_or(0) as usize,
                cover: Some(format!(
                    "https://y.qq.com/music/photo_new/T002R800x800M000{mid}.jpg"
                )),
                date: String::new(),
            })
        })
        .collect()
}

pub fn parse_album(value: &Value) -> Vec<CandidateTrack> {
    value
        .get("data")
        .and_then(|data| data.get("list"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, track)| CandidateTrack {
            title: track
                .get("songname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            artist: track
                .get("singer")
                .and_then(Value::as_array)
                .and_then(|artists| artists.first())
                .and_then(|artist| artist.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            duration_s: track.get("interval").and_then(Value::as_f64).unwrap_or(0.0),
            track: (index + 1) as u32,
            disc: 1,
        })
        .collect()
}
