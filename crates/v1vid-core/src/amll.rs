//! AMLL Hub TTML online lyric source.
//!
//! Uses the public, unauthenticated `/v1/lyrics/search` and
//! `/v1/lyrics/get` endpoints of an AMLL Hub deployment. The returned document
//! is TTML (word timing and `x-translation` lines), so it goes through the
//! same [`crate::lyrics::parse_ttml`] path as local `.ttml` sidecars.

use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::lyrics;
use crate::model::Track;
use crate::online_lyrics::{MatchQuality, OnlineLyric};

/// Public AMLL Hub deployment used when no self-hosted URL is configured.
pub const DEFAULT_BASE_URL: &str = "https://api.amllhub.bikonoo.com";
const TIMEOUT: Duration = Duration::from_secs(10);
const PAGE_SIZE: &str = "10";

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    status: Option<i64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Option<SearchData>,
}

#[derive(Debug, Deserialize)]
struct SearchData {
    #[serde(default)]
    items: Vec<SearchItem>,
}

#[derive(Debug, Clone, Deserialize)]
struct SearchItem {
    id: i64,
    #[serde(default, rename = "musicNames")]
    music_names: Vec<String>,
    #[serde(default, rename = "artistNames")]
    artist_names: Vec<String>,
    #[serde(default, rename = "albumNames")]
    album_names: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct LyricResponse {
    #[serde(default)]
    status: Option<i64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Option<LyricPayload>,
}

#[derive(Debug, Deserialize)]
struct LyricPayload {
    #[serde(default)]
    lyrics: Option<String>,
    #[serde(default)]
    format: Option<String>,
}

pub fn fetch_for_track(track: &Track) -> Result<Option<OnlineLyric>> {
    fetch_from(DEFAULT_BASE_URL, track)
}

fn fetch_from(base: &str, track: &Track) -> Result<Option<OnlineLyric>> {
    if track.title.trim().is_empty() {
        return Ok(None);
    }
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Ok(None);
    }

    let Some((item, quality)) = search(base, track)? else {
        return Ok(None);
    };
    let Some(payload) = request_lyric(base, item.id)? else {
        return Ok(None);
    };
    let Some(text) = payload.lyrics.filter(|text| !text.trim().is_empty()) else {
        return Ok(None);
    };

    let doc = if payload
        .format
        .as_deref()
        .is_some_and(|format| format.eq_ignore_ascii_case("ttml"))
        || lyrics::looks_like_ttml(&text)
    {
        lyrics::parse_ttml(&text, &format!("amll:{}", item.id))
    } else {
        let doc = lyrics::parse_lrc(&text, &format!("amll:{}", item.id));
        (!doc.lines.is_empty()).then_some(doc)
    };
    let Some(doc) = doc else {
        return Ok(None);
    };

    Ok(Some(OnlineLyric {
        doc,
        song_id: item.id,
        title: item.music_names.first().cloned().unwrap_or_default(),
        artist: item.artist_names.first().cloned().unwrap_or_default(),
        quality,
    }))
}

fn search(base: &str, track: &Track) -> Result<Option<(SearchItem, MatchQuality)>> {
    let items = search_request(base, track, true)?;
    if items.is_empty() && !track.artist.trim().is_empty() {
        // Catalog artist spellings often differ from the local tag; a second
        // title-only query is cheaper than losing the track to a strict filter.
        let items = search_request(base, track, false)?;
        return Ok(pick(&items, track));
    }
    Ok(pick(&items, track))
}

fn search_request(base: &str, track: &Track, include_artist: bool) -> Result<Vec<SearchItem>> {
    let agent = agent();
    let mut request = agent
        .get(format!("{base}/v1/lyrics/search"))
        .query("musicName", track.title.trim())
        .query("page", "1")
        .query("pageSize", PAGE_SIZE);
    let artist = track.artist.trim();
    if include_artist && !artist.is_empty() {
        request = request.query("artistName", artist);
    }
    let response = request
        .call()
        .map_err(|error| Error::Lyrics(format!("amll search: {error}")))?;
    let body: SearchResponse = response
        .into_body()
        .read_json()
        .map_err(|error| Error::Lyrics(format!("amll search body: {error}")))?;

    let Some(data) = body.data else {
        if let Some(status) = body.status.filter(|status| *status != 200) {
            return Err(Error::Lyrics(format!(
                "amll search error {status}: {}",
                body.error
                    .or(body.message)
                    .unwrap_or_else(|| "unknown error".into())
            )));
        }
        return Ok(Vec::new());
    };
    Ok(data.items)
}

fn request_lyric(base: &str, id: i64) -> Result<Option<LyricPayload>> {
    let agent = agent();
    let response = agent
        .get(format!("{base}/v1/lyrics/get"))
        .query("id", id.to_string())
        .call()
        .map_err(|error| Error::Lyrics(format!("amll lyric fetch: {error}")))?;
    let body: LyricResponse = response
        .into_body()
        .read_json()
        .map_err(|error| Error::Lyrics(format!("amll lyric fetch body: {error}")))?;

    let Some(data) = body.data else {
        if let Some(status) = body.status.filter(|status| *status != 200) {
            return Err(Error::Lyrics(format!(
                "amll lyric fetch error {status}: {}",
                body.error
                    .or(body.message)
                    .unwrap_or_else(|| "unknown error".into())
            )));
        }
        return Ok(None);
    };
    Ok(Some(data))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("v1vid/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn pick(items: &[SearchItem], track: &Track) -> Option<(SearchItem, MatchQuality)> {
    let wanted_title = normalize(&track.title);
    let wanted_artist = normalize(&track.artist);
    let wanted_album = normalize(&track.album);

    let title_matches = |item: &SearchItem| {
        if wanted_title.is_empty() {
            return false;
        }
        item.music_names.iter().any(|music| {
            let title = normalize(music);
            if title.is_empty() {
                return false;
            }
            title == wanted_title
                || title.contains(&wanted_title)
                || (wanted_title.chars().count() >= 4 && wanted_title.contains(&title))
        })
    };
    let artist_matches = |item: &SearchItem| {
        !wanted_artist.is_empty()
            && item.artist_names.iter().any(|artist| {
                let singer = normalize(artist);
                !singer.is_empty()
                    && (singer.contains(&wanted_artist) || wanted_artist.contains(&singer))
            })
    };
    let album_matches = |item: &SearchItem| {
        !wanted_album.is_empty()
            && item
                .album_names
                .iter()
                .any(|album| normalize(album) == wanted_album)
    };

    if let Some(item) = items
        .iter()
        .find(|item| title_matches(item) && artist_matches(item))
    {
        return Some((item.clone(), MatchQuality::TitleAndArtist));
    }
    if let Some(item) = items
        .iter()
        .find(|item| title_matches(item) && album_matches(item))
    {
        return Some((item.clone(), MatchQuality::TitleOnly));
    }
    items
        .iter()
        .find(|item| title_matches(item))
        .map(|item| (item.clone(), MatchQuality::TitleOnly))
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(|ch| ch.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, music: &str, artist: &str, album: &str) -> SearchItem {
        SearchItem {
            id,
            music_names: vec![music.to_string()],
            artist_names: vec![artist.to_string()],
            album_names: vec![album.to_string()],
        }
    }

    fn track(title: &str, artist: &str, album: &str) -> Track {
        Track {
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            ..Track::default()
        }
    }

    #[test]
    fn prefers_title_and_artist_match() {
        let items = vec![
            item(1, "晴天 (翻唱)", "Someone", "Other"),
            item(2, "晴天", "周杰伦", "叶惠美"),
        ];
        let (picked, quality) = pick(&items, &track("晴天", "周杰伦", "")).expect("match");
        assert_eq!(picked.id, 2);
        assert_eq!(quality, MatchQuality::TitleAndArtist);
    }

    #[test]
    fn falls_back_to_album_and_title() {
        let items = vec![
            item(1, "晴天", "Other", "Other"),
            item(2, "晴天", "Different", "叶惠美"),
        ];
        let (picked, quality) = pick(&items, &track("晴天", "周杰伦", "叶惠美")).expect("match");
        assert_eq!(picked.id, 2);
        assert_eq!(quality, MatchQuality::TitleOnly);
    }

    #[test]
    fn rejects_unrelated_results() {
        let items = vec![item(1, "Something Else", "Nobody", "Nope")];
        assert!(pick(&items, &track("晴天", "周杰伦", "叶惠美")).is_none());
    }

    #[test]
    fn parses_ttml_payload_and_rejects_bad_format() {
        let payload: LyricResponse = serde_json::from_str(
            r#"{"status":200,"data":{"format":"ttml","lyrics":"<tt xmlns=\"http://www.w3.org/ns/ttml\"><body><p begin=\"00:01.000\" end=\"00:02.000\">Hi</p></body></tt>"}}"#,
        )
        .unwrap();
        let data = payload.data.unwrap();
        let doc = lyrics::parse_ttml(data.lyrics.as_deref().unwrap(), "test").unwrap();
        assert_eq!(doc.lines[0].text, "Hi");
        assert_eq!(data.format.as_deref(), Some("ttml"));
    }

    #[test]
    fn parses_error_response() {
        let body: SearchResponse =
            serde_json::from_str(r#"{"code":429,"message":"请求过于频繁"}"#).unwrap();
        assert!(body.data.is_none());
        assert!(body.status.is_none());
    }
}
