//! Meting-compatible lyric fallback.
//!
//! Meting is a thin REST front end over the Chinese music catalogs: one call
//! searches, another returns a payload for a catalog id. It is a fallback, not a
//! replacement — the built-in source is asked first, and this is only reached
//! for tracks that source cannot serve.
//!
//! Two things about public instances shape this module. First, they are PHP
//! scripts that emit warnings: a body can be HTML diagnostics followed by the
//! JSON, so parsing starts at the first brace rather than at byte zero. Second,
//! the lyric a payload points at is a URL, not the text, so a second request is
//! needed and its encoding has to be guessed because `.lrc` files in the wild are
//! often GBK.

use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::error::{Error, Result};
use crate::lyrics::{self, LyricDoc};
use crate::model::Track;

const TIMEOUT: Duration = Duration::from_secs(10);
/// Server slug asked for by default: the catalog with the widest lyric coverage.
const SERVER: &str = "netease";

#[derive(Debug, Deserialize)]
struct SearchHit {
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default, deserialize_with = "deserialize_text")]
    name: String,
    #[serde(default, deserialize_with = "deserialize_text")]
    artist: String,
}

fn deserialize_text<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(text_value(&value))
}

fn text_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(text_value)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" / "),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("v1vid/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Lyrics for `track` from a Meting-compatible endpoint, or `None` when the
/// catalog has nothing usable.
pub fn fetch(base: &str, track: &Track) -> Result<Option<LyricDoc>> {
    let title = track.title.trim();
    if title.is_empty() {
        return Ok(None);
    }

    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Ok(None);
    }

    let query = if track.artist.trim().is_empty() {
        title.to_string()
    } else {
        format!("{title} {}", track.artist.trim())
    };

    let Some(id) = search(base, &query, track)? else {
        return Ok(None);
    };

    let Some(text) = fetch_lyric_text(base, &id)? else {
        return Ok(None);
    };

    let doc = lyrics::parse_lrc(&text, &format!("meting:{id}"));
    if doc.lines.is_empty() {
        return Ok(None);
    }

    Ok(Some(doc))
}

fn search(base: &str, query: &str, track: &Track) -> Result<Option<String>> {
    let url = format!("{base}/?server={SERVER}&type=search&id={}", encode(query));
    let body = get_text(&url)?.ok_or_else(|| Error::Lyrics("meting search: empty body".into()))?;
    let hits: Vec<SearchHit> = serde_json::from_str(json_slice(&body))
        .map_err(|error| Error::Lyrics(format!("meting search body: {error}")))?;

    Ok(pick(&hits, track))
}

/// Some Meting instances link to the lyric (`type=lrc` -> URL in `lrc`), while
/// others inline it (`type=lyric` -> `{"lyric":"[00:01]..."}`). Try the
/// standard endpoint first and fall back to the inline one.
fn fetch_lyric_text(base: &str, id: &str) -> Result<Option<String>> {
    let mut last_error = None;
    for kind in ["lrc", "lyric"] {
        let url = format!("{base}/?server={SERVER}&type={kind}&id={}", encode(id));
        match get_text(&url) {
            Ok(Some(body)) => {
                if let Some(text) = lyric_from_payload(&body)? {
                    return Ok(Some(text));
                }
            }
            Ok(None) => {}
            Err(error) => last_error = Some(error),
        }
    }
    match last_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

fn lyric_from_payload(body: &str) -> Result<Option<String>> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(json_slice(body)) {
        match &value {
            serde_json::Value::String(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return Ok(None);
                }
                if text.starts_with("http") {
                    return get_text(text);
                }
                return Ok(looks_like_lrc(text).then(|| text.to_string()));
            }
            serde_json::Value::Object(map) => {
                for key in ["lrc", "lyric"] {
                    let Some(serde_json::Value::String(text)) = map.get(key) else {
                        continue;
                    };
                    let text = text.trim();
                    if text.is_empty() {
                        continue;
                    }
                    if text.starts_with("http") {
                        return get_text(text);
                    }
                    if looks_like_lrc(text) {
                        return Ok(Some(text.to_string()));
                    }
                }
                return Ok(None);
            }
            _ => {}
        }
    }

    let trimmed = body.trim();
    if trimmed.starts_with("http") {
        return get_text(trimmed);
    }
    if looks_like_lrc(trimmed) {
        return Ok(Some(trimmed.to_string()));
    }
    Ok(None)
}

fn looks_like_lrc(text: &str) -> bool {
    text.contains('[') && text.contains(']') && text.contains(':')
}

fn get_text(url: &str) -> Result<Option<String>> {
    let agent = agent();
    let response = match agent.get(url).call() {
        Ok(response) => response,
        Err(error) => return Err(Error::Lyrics(format!("meting fetch {url}: {error}"))),
    };

    let body = response
        .into_body()
        .read_to_vec()
        .map_err(|error| Error::Lyrics(format!("meting body {url}: {error}")))?;

    if body.is_empty() {
        return Ok(None);
    }

    Ok(Some(lyrics::decode_text(&body)))
}

/// Trim everything before the first brace.
///
/// Public instances run with display_errors on, so a notice or deprecation
/// warning can precede the JSON. Anything else in the prefix is noise, and the
/// payload is the object that follows it.
fn json_slice(body: &str) -> &str {
    match body.find(['{', '[']) {
        Some(start) => &body[start..],
        None => body,
    }
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Catalog id of the best hit, if any.
///
/// The same rule as the built-in source: an exact title with a matching artist
/// wins, a bare title is accepted only when nothing better exists, and unrelated
/// titles are rejected rather than guessed at.
fn pick(hits: &[SearchHit], track: &Track) -> Option<String> {
    let wanted_title = normalize(&track.title);
    let wanted_artist = normalize(&track.artist);

    let title_matches = |hit: &SearchHit| {
        let title = normalize(&hit.name);
        if title.is_empty() || wanted_title.is_empty() {
            return false;
        }

        title == wanted_title
            || title.contains(&wanted_title)
            || (title.chars().count() >= 4 && wanted_title.contains(&title))
    };

    let artist_matches = |hit: &SearchHit| {
        if wanted_artist.is_empty() {
            return false;
        }

        let artist = normalize(&hit.artist);
        !artist.is_empty() && (artist.contains(&wanted_artist) || wanted_artist.contains(&artist))
    };

    let id_of = |hit: &SearchHit| match &hit.id {
        serde_json::Value::Number(number) => Some(number.to_string()),
        serde_json::Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        _ => None,
    };

    if let Some(hit) = hits
        .iter()
        .find(|hit| title_matches(hit) && artist_matches(hit))
    {
        return id_of(hit);
    }

    hits.iter().find(|hit| title_matches(hit)).and_then(id_of)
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

    fn hit(id: serde_json::Value, name: &str, artist: &str) -> SearchHit {
        SearchHit {
            id,
            name: name.to_string(),
            artist: artist.to_string(),
        }
    }

    fn track(title: &str, artist: &str) -> Track {
        Track {
            title: title.to_string(),
            artist: artist.to_string(),
            ..Track::default()
        }
    }

    #[test]
    fn json_slice_drops_php_warnings() {
        let body = "<b>Deprecated</b>: Function utf8_encode() is deprecated in <b>/www/x.php</b> on line <b>998</b><br />\n{\"name\":\"a\"}";
        assert_eq!(json_slice(body), "{\"name\":\"a\"}");
    }

    #[test]
    fn json_slice_keeps_a_clean_body_untouched() {
        assert_eq!(json_slice("{\"a\":1}"), "{\"a\":1}");
        assert_eq!(json_slice("[1,2]"), "[1,2]");
    }

    #[test]
    fn prefers_the_title_and_artist_hit() {
        let hits = vec![
            hit(serde_json::json!(1), "Compass (Cover)", "Someone"),
            hit(serde_json::json!(2), "Compass", "Mili"),
        ];

        assert_eq!(pick(&hits, &track("Compass", "Mili")), Some("2".into()));
    }

    #[test]
    fn accepts_a_numeric_or_string_id() {
        let numeric = vec![hit(serde_json::json!(1351620362), "Song", "Artist")];
        let text = vec![hit(serde_json::json!("1351620362"), "Song", "Artist")];

        assert_eq!(
            pick(&numeric, &track("Song", "Artist")),
            Some("1351620362".into())
        );
        assert_eq!(
            pick(&text, &track("Song", "Artist")),
            Some("1351620362".into())
        );
    }

    #[test]
    fn rejects_an_unrelated_title() {
        let hits = vec![hit(serde_json::json!(1), "Something Else", "Nobody")];

        assert_eq!(pick(&hits, &track("Compass", "Mili")), None);
    }

    #[test]
    fn accepts_artist_arrays_from_meting_instances() {
        let body =
            r#"[{"id":255020,"name":"刀马旦","artist":["李玟","周杰伦"],"album":"Promise"}]"#;
        let hits: Vec<SearchHit> = serde_json::from_str(body).unwrap();
        assert_eq!(hits[0].artist, "李玟 / 周杰伦");
        assert_eq!(
            pick(&hits, &track("刀马旦", "周杰伦")),
            Some("255020".into())
        );
    }

    #[test]
    fn parses_inline_lrc_payloads_and_ignores_error_objects() {
        let inline = r#"{"lyric":"[00:01.00]hello","tlyric":""}"#;
        assert_eq!(
            lyric_from_payload(inline).unwrap(),
            Some("[00:01.00]hello".into())
        );
        let lrc = r#"{"lrc":"[00:01.00]hello"}"#;
        assert_eq!(
            lyric_from_payload(lrc).unwrap(),
            Some("[00:01.00]hello".into())
        );
        assert_eq!(
            lyric_from_payload("[00:02.00]raw").unwrap(),
            Some("[00:02.00]raw".into())
        );
        assert_eq!(
            lyric_from_payload(r#"{"error":"Invalid type parameter"}"#).unwrap(),
            None
        );
    }

    #[test]
    fn percent_encodes_a_query_with_spaces_and_cjk() {
        assert_eq!(encode("a b"), "a%20b");
        assert_eq!(encode("歌"), "%E6%AD%8C");
    }
}
