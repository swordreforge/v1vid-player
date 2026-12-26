//! Title/artist/album normalization and local album-context inference ported
//! from the `补齐.py` prototype without pulling in Python or a regex crate.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ContextFile<'a> {
    pub path: &'a Path,
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub album_artist: Option<&'a str>,
}

pub fn is_cjk(text: &str) -> bool {
    text.chars().any(|ch| {
        ('\u{3040}'..='\u{30ff}').contains(&ch) || ('\u{4e00}'..='\u{9fff}').contains(&ch)
    })
}

fn separator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '-' | '_'
                | '·'
                | '・'
                | ','
                | '，'
                | '.'
                | '。'
                | ':'
                | '：'
                | ';'
                | '；'
                | '\''
                | '"'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
                | '&'
                | '+'
                | '/'
                | '\\'
                | '|'
                | '!'
                | '！'
                | '?'
                | '？'
                | '~'
                | '～'
        )
}

pub fn norm(text: &str) -> String {
    let mut spaced = String::with_capacity(text.len());
    for ch in text.chars() {
        if separator(ch) {
            spaced.push(' ');
        } else {
            for lower in ch.to_lowercase() {
                spaced.push(lower);
            }
        }
    }
    let filtered: Vec<&str> = spaced
        .split_whitespace()
        .filter(|word| !matches!(*word, "the" | "a" | "an" | "and" | "of" | "vol" | "volume"))
        .collect();
    filtered.join(" ")
}

fn levenshtein_chars(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Similarity similar to Python's `max(SequenceMatcher.ratio(), Jaccard)`.
/// SequenceMatcher is an edit-distance-like ratio; normalized Levenshtein is
/// close enough and deterministic, with Jaccard covering word reordering.
pub fn sim(a: &str, b: &str) -> f64 {
    let a = norm(a);
    let b = norm(b);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let max_len = a.chars().count().max(b.chars().count());
    let ratio = 1.0 - (levenshtein_chars(&a, &b) as f64 / max_len as f64);
    let sa: std::collections::HashSet<&str> = a.split_whitespace().collect();
    let sb: std::collections::HashSet<&str> = b.split_whitespace().collect();
    let union = sa.union(&sb).count();
    let jac = if union == 0 {
        0.0
    } else {
        sa.intersection(&sb).count() as f64 / union as f64
    };
    ratio.max(jac)
}

fn is_open_bracket(ch: char) -> bool {
    matches!(ch, '(' | '（' | '[' | '【')
}

fn is_close_bracket(ch: char) -> bool {
    matches!(ch, ')' | '）' | ']' | '】')
}

/// Replace bracketed groups matching `predicate` with a space, preserving the
/// rest of the text.
fn rewrite_brackets(text: &str, mut predicate: impl FnMut(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((start, open)) = rest.char_indices().find(|(_, ch)| is_open_bracket(*ch)) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let open_len = open.len_utf8();
        if let Some((rel_end, close)) = after[open_len..]
            .char_indices()
            .find(|(_, ch)| is_close_bracket(*ch))
        {
            let end = open_len + rel_end;
            let inner = &after[open_len..end];
            if predicate(inner) {
                out.push(' ');
            } else {
                out.push_str(&after[..end + close.len_utf8()]);
            }
            rest = &after[end + close.len_utf8()..];
        } else {
            out.push_str(after);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_year_prefix(text: &str) -> String {
    let trimmed = text.trim_start();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 4 && bytes[..4].iter().all(u8::is_ascii_digit) {
        let after = trimmed[4..].trim_start();
        if let Some(rest) = after
            .strip_prefix('-')
            .or_else(|| after.strip_prefix('–'))
            .or_else(|| after.strip_prefix('—'))
        {
            return rest.trim_start().to_string();
        }
    }
    trimmed.to_string()
}

fn looks_like_side(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for prefix in ["side", "disc", "disk"] {
        if let Some(rest) = lower.trim_start().strip_prefix(prefix) {
            let rest = rest.trim_start_matches([' ', '.', '-', '_']);
            if rest.len() == 1 && matches!(rest.as_bytes()[0], b'a'..=b'd') {
                return true;
            }
        }
    }
    false
}

pub fn base_title(text: &str) -> String {
    let no_brackets = rewrite_brackets(text, |_| true);
    let no_side = no_brackets
        .split_whitespace()
        .filter(|word| !looks_like_side(word))
        .collect::<Vec<_>>()
        .join(" ");
    let no_year = strip_year_prefix(&no_side);
    collapse_ws(no_year.trim_matches(|ch: char| ch.is_whitespace() || "-_.".contains(ch)))
}

fn is_spec_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "hi-res"
            | "hires"
            | "web"
            | "vinyl"
            | "lp"
            | "sacd"
            | "dsd"
            | "dsd64"
            | "dsd128"
            | "dsd256"
            | "flac"
            | "wav"
            | "bit"
            | "remaster"
            | "remastered"
            | "deluxe"
            | "reissue"
            | "立体声"
            | "无损"
            | "分轨"
            | "24-96"
            | "24-192"
            | "16-44"
    ) {
        return true;
    }
    // 96kHz, 24bit, 96k, DSD512, etc.
    let digits = lower.chars().filter(char::is_ascii_digit).count();
    let has_unit = ["khz", "k", "bit", "dsd", "hz"]
        .iter()
        .any(|unit| lower.contains(unit));
    digits > 0 && has_unit
}

fn is_spec_bracket(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    let compact = trimmed.to_ascii_lowercase().replace(['-', '_'], " ");
    if is_spec_token(&compact) || is_spec_token(&compact.replace(' ', "-")) {
        return true;
    }
    let tokens: Vec<&str> = trimmed
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '_' | '/'))
        .filter(|token| !token.is_empty())
        .collect();
    !tokens.is_empty() && tokens.iter().all(|token| is_spec_token(token))
}

pub fn clean_album(text: &str) -> String {
    let no_spec = rewrite_brackets(text, is_spec_bracket);
    let no_side = no_spec
        .split_whitespace()
        .filter(|word| !looks_like_side(word))
        .collect::<Vec<_>>()
        .join(" ");
    collapse_ws(no_side.trim_matches(|ch: char| ch.is_whitespace() || "-_.".contains(ch)))
}

pub fn is_technical(name: &str) -> bool {
    let normalized = name
        .to_ascii_lowercase()
        .replace("hi-res", "hires")
        .replace("hi res", "hires");
    let without_brackets = rewrite_brackets(&normalized, |_| true);
    let tokens: Vec<&str> = without_brackets
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '_' | '/' | '.'))
        .filter(|token| !token.is_empty())
        .collect();
    tokens.is_empty() || tokens.iter().all(|token| is_spec_token(token))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTrackName {
    pub disc: Option<u32>,
    pub track: Option<u32>,
    pub title: String,
}

pub fn parse_track_name(stem: &str) -> Option<ParsedTrackName> {
    let bytes = stem.as_bytes();
    let mut index = 0usize;
    let mut disc = None;
    if matches!(bytes.first(), Some(b'A'..=b'D' | b'a'..=b'd')) {
        let letter = bytes[0].to_ascii_uppercase();
        disc = Some(u32::from(letter - b'A') + 1);
        index = 1;
    }
    let digits_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digits_start || index - digits_start > 3 {
        return None;
    }
    let track: u32 = stem[digits_start..index].parse().ok()?;
    // Require a separator between number and title.
    let mut sep_end = index;
    while sep_end < bytes.len() && matches!(bytes[sep_end], b' ' | b'-' | b'.' | b'_' | b'\t') {
        sep_end += 1;
    }
    if sep_end == index {
        return None;
    }
    let title = stem[sep_end..].trim();
    if title.is_empty() {
        return None;
    }
    Some(ParsedTrackName {
        disc,
        track: Some(track),
        title: title.to_string(),
    })
}

fn has_title_suffix(stem: &str) -> Option<&str> {
    // Strip trailing technical quality suffixes such as " - 96kHz-24bit" or
    // " [24bit]" without needing a regex engine.
    let lower = stem.to_ascii_lowercase();
    let mut cut = None;
    for marker in [
        " - 24bit", " - 16bit", " - 96khz", " - 44khz", " [24bit", " [16bit",
    ] {
        if let Some(pos) = lower.find(marker) {
            cut = Some(cut.map_or(pos, |old: usize| old.min(pos)));
        }
    }
    if let Some(pos) = cut
        && pos > 0
    {
        return Some(&stem[..pos]);
    }
    None
}

pub fn clean_title(stem: &str) -> String {
    let title = has_title_suffix(stem).unwrap_or(stem);
    collapse_ws(title.trim_matches(|ch: char| ch.is_whitespace() || "-_.".contains(ch))).to_string()
}

pub fn parse_and_clean(stem: &str) -> (Option<u32>, Option<u32>, String) {
    if let Some(parsed) = parse_track_name(stem) {
        (parsed.disc, parsed.track, clean_title(&parsed.title))
    } else {
        (None, None, clean_title(stem))
    }
}

fn parent_chain(path: &Path, max_up: usize) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut current = path.parent().map(Path::to_path_buf);
    while let Some(dir) = current {
        chain.push(dir.clone());
        if chain.len() >= max_up {
            break;
        }
        current = dir.parent().map(Path::to_path_buf);
    }
    chain
}

fn is_container_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "lps",
        "discography",
        "collection",
        "albums",
        "全集",
        "精选",
        "专辑",
    ]
    .iter()
    .any(|needle| lower.ends_with(needle))
        || lower == "lp's"
        || lower == "lp"
}

/// Infer `(artist, album)` from tags first, then directory layout. Mirrors
/// `album_context` in `补齐.py`, adapted for arbitrary configured roots.
pub fn album_context(files: &[ContextFile<'_>], root: Option<&Path>) -> (String, String) {
    let Some(first) = files.first() else {
        return (String::new(), String::new());
    };
    let mut votes: HashMap<&str, usize> = HashMap::new();
    for file in files {
        let artist = file
            .album_artist
            .filter(|value| !value.trim().is_empty())
            .or_else(|| file.artist.filter(|value| !value.trim().is_empty()));
        if let Some(artist) = artist {
            *votes.entry(artist.trim()).or_insert(0) += 1;
        }
    }
    let mut artist = votes
        .into_iter()
        .max_by(|(a_name, a_count), (b_name, b_count)| {
            a_count.cmp(b_count).then_with(|| b_name.cmp(a_name))
        })
        .map(|(name, _)| name.to_string())
        .unwrap_or_default();
    let mut album = first
        .album
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_default();

    if !artist.is_empty()
        && !album.is_empty()
        && (sim(&artist, &album) > 0.85
            || (!norm(&artist).is_empty() && norm(&album).contains(&norm(&artist))))
    {
        artist.clear();
    }

    let mut chain = parent_chain(first.path, 5);
    if let Some(root) = root {
        let root = root.to_path_buf();
        if let Some(index) = chain.iter().position(|dir| dir == &root) {
            chain.truncate(index);
        } else if let Some(index) = chain.iter().position(|dir| dir.starts_with(&root)) {
            // Keep directories strictly below the root.
            chain.truncate(index + 1);
            chain.retain(|dir| dir != &root);
        }
    }

    let mut album_dir: Option<PathBuf> = None;
    if album.is_empty() {
        for dir in &chain {
            let name = dir
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if !is_technical(name) && !clean_album(name).is_empty() {
                album_dir = Some(dir.clone());
                album = clean_album(name);
                break;
            }
        }
        if album.is_empty()
            && let Some(name) = chain
                .first()
                .and_then(|dir| dir.file_name())
                .and_then(|value| value.to_str())
        {
            album = clean_album(name);
        }
    }

    if artist.is_empty() {
        if album_dir.is_none() {
            for dir in &chain {
                let name = dir
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("");
                let cleaned = clean_album(name);
                if !cleaned.is_empty() && sim(&cleaned, &album) > 0.8 {
                    album_dir = Some(dir.clone());
                    break;
                }
            }
        }
        let album_index = album_dir
            .as_ref()
            .and_then(|dir| chain.iter().position(|candidate| candidate == dir));
        if let Some(index) = album_index {
            for dir in chain.iter().skip(index + 1) {
                let name = dir
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("");
                let cleaned = clean_album(name);
                if !cleaned.is_empty() && !is_technical(name) {
                    artist = cleaned.split(" - ").next().unwrap_or("").trim().to_string();
                    break;
                }
            }
        }
    }

    let stripped_album = strip_year_prefix(&album);
    if stripped_album != album {
        let tail = stripped_album.trim();
        if !tail.is_empty()
            && (artist.is_empty()
                || is_container_dir(
                    chain
                        .iter()
                        .find(|dir| {
                            dir.file_name().and_then(|v| v.to_str()) == Some(artist.as_str())
                        })
                        .and_then(|dir| dir.file_name())
                        .and_then(|value| value.to_str())
                        .unwrap_or(&artist),
                ))
        {
            artist = tail
                .split(['[', '(', '（'])
                .next()
                .unwrap_or(tail)
                .trim()
                .to_string();
            album = tail.to_string();
        }
    }
    if album.contains(" - ") && artist.is_empty() {
        let mut parts = album.splitn(2, " - ");
        artist = parts.next().unwrap_or("").trim().to_string();
        album = parts.next().unwrap_or("").trim().to_string();
    }
    (artist, clean_album(&album))
}

fn noise_cut(album: &str) -> String {
    let lower = album.to_ascii_lowercase();
    let mut cut = album.len();
    for needle in [
        " lp",
        " ep",
        " vinyl",
        " remaster",
        " deluxe",
        " edition",
        " superdisc",
        " press",
    ] {
        if let Some(pos) = lower.find(needle) {
            cut = cut.min(pos);
        }
    }
    album[..cut]
        .trim_matches(|ch: char| ch.is_whitespace() || "-_.".contains(ch))
        .to_string()
}

pub fn album_variants(album: &str) -> Vec<String> {
    let base = base_title(album);
    let mut out = Vec::new();
    if !base.is_empty() {
        out.push(base.clone());
    }
    let stripped = strip_year_prefix(&base);
    if !stripped.is_empty() && !out.contains(&stripped) {
        out.push(stripped);
    }
    let cut = noise_cut(out.first().map(String::as_str).unwrap_or(album));
    if !cut.is_empty() && !out.contains(&cut) {
        out.push(cut);
    }
    out.truncate(3);
    if out.is_empty() {
        out.push(album.trim().to_string());
    }
    out
}

pub fn build_queries(artist: &str, album: &str, artists: &[String]) -> Vec<String> {
    let mut variants = album_variants(album);
    if !album.trim().is_empty() && !variants.iter().any(|value| value == album.trim()) {
        variants.push(album.trim().to_string());
    }
    let mut queries = Vec::new();
    let mut artists_for_query: Vec<&str> = Vec::new();
    if !artist.trim().is_empty() {
        artists_for_query.push(artist.trim());
    }
    for other in artists {
        let other = other.trim();
        if !other.is_empty() && !artists_for_query.contains(&other) {
            artists_for_query.push(other);
        }
    }
    artists_for_query.push("");
    for name in artists_for_query {
        for variant in &variants {
            let query = format!("{name} {variant}").trim().to_string();
            let query = collapse_ws(&query);
            if !query.is_empty() && !queries.contains(&query) {
                queries.push(query);
            }
            if queries.len() >= 6 {
                return queries;
            }
        }
    }
    queries
}

pub fn is_compilation_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["单曲", "未收录", "精选", "合辑", "collection", "misc"]
        .iter()
        .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_and_similarity_cover_cjk_and_latin() {
        assert_eq!(norm("  The Album - Vol. 2 "), "album 2");
        assert!(sim("Carpenters", "carpenters") == 1.0);
        assert!(sim("叶惠美", "叶惠美") == 1.0);
        assert!(is_cjk("叶惠美"));
        assert!(!is_cjk("Carpenters"));
    }

    #[test]
    fn clean_album_and_base_title_strip_spec_suffixes() {
        assert_eq!(base_title("Album (Deluxe Edition)"), "Album");
        assert_eq!(clean_album("Album [96kHz-24bit]"), "Album");
        assert_eq!(clean_album("Album (Hi-Res)"), "Album");
        assert_eq!(base_title("2017 - Album"), "Album");
        assert_eq!(clean_album("专辑（Hi-Res）"), "专辑");
        assert_eq!(base_title("专辑【豪华版】"), "专辑");
    }

    #[test]
    fn parse_track_name_handles_disc_letters_and_numbers() {
        let parsed = parse_track_name("A03 - Song Name").unwrap();
        assert_eq!(parsed.disc, Some(1));
        assert_eq!(parsed.track, Some(3));
        assert_eq!(parsed.title, "Song Name");
        let parsed = parse_track_name("12. Title").unwrap();
        assert_eq!(parsed.disc, None);
        assert_eq!(parsed.track, Some(12));
        assert_eq!(clean_title(&parsed.title), "Title");
        assert!(parse_track_name("NoTrack").is_none());
    }

    #[test]
    fn album_context_prefers_tags_and_climbs_technical_dirs() {
        let file = PathBuf::from("music")
            .join("Artist")
            .join("Album")
            .join("Hi-Res 96kHz-24bit")
            .join("01 - Track.flac");
        let root = PathBuf::from("music");
        let files = [ContextFile {
            path: file.as_path(),
            title: Some("Track"),
            artist: Some("Artist"),
            album: Some("Album"),
            album_artist: None,
        }];
        let (artist, album) = album_context(&files, Some(root.as_path()));
        assert_eq!(artist, "Artist");
        assert_eq!(album, "Album");

        let untagged = [ContextFile {
            path: file.as_path(),
            title: None,
            artist: None,
            album: None,
            album_artist: None,
        }];
        let (artist, album) = album_context(&untagged, Some(root.as_path()));
        assert_eq!(artist, "Artist");
        assert_eq!(album, "Album");
    }

    #[test]
    fn query_variants_and_compilation_detection() {
        let queries = build_queries("Artist", "Album (Deluxe)", &["Other".into()]);
        assert!(queries.iter().any(|q| q == "Artist Album"));
        assert!(queries.len() <= 6);
        assert!(is_compilation_dir("单曲及未收录发行"));
        assert!(!is_compilation_dir("Album"));
    }

    #[test]
    fn bracket_and_similarity_helpers_survive_malformed_unicode() {
        for text in [
            "专辑（未闭合",
            "a (b [c]",
            "名前】",
            "（（（",
            "😀（测试）",
            "Album ((( [",
        ] {
            let _ = base_title(text);
            let _ = clean_album(text);
            let _ = clean_title(text);
            let _ = sim(text, "other");
            let _ = album_variants(text);
            let _ = build_queries(text, text, &[text.to_string()]);
        }
        assert_eq!(clean_album("专辑（Hi-Res）"), "专辑");
        assert_eq!(base_title("专辑【豪华版】"), "专辑");
    }

    #[test]
    fn track_name_parser_rejects_overflow_and_empty_titles() {
        assert!(parse_track_name("999999999 Track").is_none());
        assert!(parse_track_name("01 - ").is_none());
        assert!(parse_track_name("").is_none());
        let parsed = parse_track_name("A01 - 晴天 🌧").unwrap();
        assert_eq!(parsed.disc, Some(1));
        assert_eq!(parsed.track, Some(1));
        assert_eq!(parsed.title, "晴天 🌧");
        let parsed = parse_track_name("123. Title").unwrap();
        assert_eq!(parsed.track, Some(123));
        assert_eq!(parsed.disc, None);
    }

    #[test]
    fn query_builder_handles_empty_context_and_duplicates() {
        let queries = build_queries("", "", &["".into(), "  ".into()]);
        assert!(queries.is_empty(), "{queries:?}");
        let queries = build_queries("Artist", "Album", &["Artist".into(), "Artist".into()]);
        assert!(!queries.is_empty());
        assert!(queries.iter().all(|query| !query.trim().is_empty()));
        assert_eq!(
            queries
                .iter()
                .filter(|query| query.as_str() == "Artist Album")
                .count(),
            1
        );
    }
}
