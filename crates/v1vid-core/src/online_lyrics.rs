use std::time::Duration;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::lyrics::LyricDoc;
use crate::model::Track;

const SEARCH_URL: &str = "https://api.vkeys.cn/v2/music/tencent/search/song";
const LYRIC_URL: &str = "https://api.vkeys.cn/v2/music/tencent/lyric";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    code: Option<i64>,
    #[serde(default)]
    message: Option<String>,
    data: Option<Vec<SearchItem>>,
}

#[derive(Debug, Clone, Deserialize)]
struct SearchItem {
    id: i64,
    #[serde(default)]
    song: String,
    #[serde(default)]
    singer: String,
    #[serde(default)]
    album: String,
}

#[derive(Debug, Deserialize)]
struct LyricResponse {
    data: Option<LyricPayload>,
}

#[derive(Debug, Deserialize)]
struct LyricPayload {
    #[serde(default)]
    lrc: Option<String>,
    #[serde(default)]
    trans: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchQuality {
    TitleAndArtist,
    TitleOnly,
}

#[derive(Debug, Clone)]
pub struct OnlineLyric {
    pub doc: LyricDoc,
    pub song_id: i64,
    pub title: String,
    pub artist: String,
    pub quality: MatchQuality,
}

pub fn fetch_for_track(track: &Track) -> Result<Option<OnlineLyric>> {
    let title = track.title.trim();
    if title.is_empty() {
        return Ok(None);
    }

    let query = if track.artist.trim().is_empty() {
        title.to_string()
    } else {
        format!("{title} {}", track.artist.trim())
    };

    let Some((item, quality)) = search(&query, track)? else {
        return Ok(None);
    };

    let Some(payload) = request_lyric(item.id)? else {
        return Ok(None);
    };

    let Some(lrc) = payload.lrc.filter(|text| !text.trim().is_empty()) else {
        return Ok(None);
    };

    let mut doc = crate::lyrics::parse_lrc(&lrc, &format!("gecimi:{}", item.id));

    if let Some(trans) = payload.trans.filter(|text| !text.trim().is_empty()) {
        let translation = crate::lyrics::parse_lrc(&trans, "translation");
        merge_translation(&mut doc, &translation);
    }

    Ok(Some(OnlineLyric {
        doc,
        song_id: item.id,
        title: item.song,
        artist: item.singer,
        quality,
    }))
}

fn search(query: &str, track: &Track) -> Result<Option<(SearchItem, MatchQuality)>> {
    let agent = agent();
    let response = agent
        .get(SEARCH_URL)
        .query("word", query)
        .query("num", "10")
        .call()
        .map_err(|error| Error::Lyrics(format!("lyric search: {error}")))?;

    let body: SearchResponse = response
        .into_body()
        .read_json()
        .map_err(|error| Error::Lyrics(format!("lyric search body: {error}")))?;

    let Some(items) = body.data else {
        if let Some(code) = body.code.filter(|code| *code != 200 && *code != 0) {
            return Err(Error::Lyrics(format!(
                "lyric search API error {code}: {}",
                body.message.unwrap_or_default()
            )));
        }
        return Ok(None);
    };
    if items.is_empty()
        && let Some(code) = body.code.filter(|code| *code != 200 && *code != 0)
    {
        return Err(Error::Lyrics(format!(
            "lyric search API error {code}: {}",
            body.message.unwrap_or_default()
        )));
    }

    Ok(pick(&items, track))
}

fn request_lyric(song_id: i64) -> Result<Option<LyricPayload>> {
    let agent = agent();
    let response = agent
        .get(LYRIC_URL)
        .query("id", song_id.to_string())
        .call()
        .map_err(|error| Error::Lyrics(format!("lyric fetch: {error}")))?;

    let body: LyricResponse = response
        .into_body()
        .read_json()
        .map_err(|error| Error::Lyrics(format!("lyric fetch body: {error}")))?;

    Ok(body.data)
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

    let title_matches = |item: &SearchItem| {
        let title = normalize(&item.song);
        if title.is_empty() || wanted_title.is_empty() {
            return false;
        }

        // Local titles are often file-stem derived (`Artist - Song_20k`), so the
        // library title can be strictly longer than the catalog title. Only allow
        // the reverse direction for titles long enough to be meaningful.
        title == wanted_title
            || title.contains(&wanted_title)
            || (title.chars().count() >= 4 && wanted_title.contains(&title))
    };

    let artist_matches = |item: &SearchItem| {
        if wanted_artist.is_empty() {
            return false;
        }

        let singer = normalize(&item.singer);
        !singer.is_empty() && (singer.contains(&wanted_artist) || wanted_artist.contains(&singer))
    };

    if let Some(item) = items
        .iter()
        .find(|item| title_matches(item) && artist_matches(item))
    {
        return Some((item.clone(), MatchQuality::TitleAndArtist));
    }

    if let Some(item) = items.iter().find(|item| {
        !track.album.trim().is_empty()
            && title_matches(item)
            && normalize(&item.album) == normalize(&track.album)
    }) {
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

fn merge_translation(doc: &mut LyricDoc, translation: &LyricDoc) {
    for line in &mut doc.lines {
        if line.translation.is_some() {
            continue;
        }

        let found = translation
            .lines
            .iter()
            .find(|candidate| candidate.start_ms == line.start_ms)
            .map(|candidate| candidate.text.trim())
            .filter(|text| !text.is_empty() && *text != "//");

        if let Some(text) = found {
            line.translation = Some(text.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, song: &str, singer: &str, album: &str) -> SearchItem {
        SearchItem {
            id,
            song: song.to_string(),
            singer: singer.to_string(),
            album: album.to_string(),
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
            item(
                1,
                "world.execute (me) ; (翻奏: Mili)",
                "Bio-Hazard",
                "纸带八音盒",
            ),
            item(2, "World.execute (me)", "Mili", "Miracle Milk"),
        ];

        let (picked, quality) =
            pick(&items, &track("world.execute (me) ;", "Mili", "")).expect("match");

        assert_eq!(picked.id, 2);
        assert_eq!(quality, MatchQuality::TitleAndArtist);
    }

    #[test]
    fn falls_back_to_title_match() {
        let items = vec![item(7, "Compass", "Mili", "Compass")];
        let (picked, quality) =
            pick(&items, &track("Compass", "Unknown Artist", "Compass")).expect("match");

        assert_eq!(picked.id, 7);
        assert_eq!(quality, MatchQuality::TitleOnly);
    }

    #[test]
    fn matches_when_local_title_is_file_stem_derived() {
        let items = vec![
            item(108879872, "world.execute(me);", "Mili", ""),
            item(125602499, "World.execute (me)", "Mili", ""),
        ];

        let (picked, quality) =
            pick(&items, &track("Mili - world.execute (me) ;_20k", "", "")).expect("match");

        assert_eq!(picked.id, 108879872);
        assert_eq!(quality, MatchQuality::TitleOnly);
    }

    #[test]
    fn reverse_title_match_ignores_tiny_catalog_titles() {
        let items = vec![item(1, "me", "Nobody", "")];
        assert!(pick(&items, &track("Something About Me", "Mili", "")).is_none());
    }

    #[test]
    fn rejects_unrelated_results() {
        let items = vec![item(1, "Something Else", "Nobody", "Nope")];
        assert!(pick(&items, &track("Compass", "Mili", "")).is_none());
    }

    #[test]
    fn normalize_ignores_punctuation_and_case() {
        assert_eq!(normalize("World.Execute (me);"), "worldexecuteme");
    }
}
