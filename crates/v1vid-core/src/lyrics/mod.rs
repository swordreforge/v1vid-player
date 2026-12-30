use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;

mod embedded;
mod tokens;
mod translation;
mod ttml;

pub use tokens::LyricToken;
pub use translation::{
    DEFAULT_TRANSLATION_PREFERENCE, LyricLanguage, LyricTranslation, LyricTranslationSource,
    detect_document_language, detect_line_language, parse_language_code,
    system_translation_preference, translation_preference,
};
pub(crate) use translation::{
    TranslationRow, merge_translation_rows, parse_translation_rows, translation_rows_from_doc,
};
pub(crate) use ttml::looks_like_ttml;
pub use ttml::{load_ttml, parse_ttml, parse_ttml_time};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LyricDoc {
    pub source: String,
    pub format: String,
    #[serde(default)]
    pub offset_ms: i64,
    pub lines: Vec<LyricLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LyricLine {
    pub start_ms: i64,
    #[serde(default)]
    pub end_ms: Option<i64>,
    pub text: String,
    /// Legacy single-translation field kept for old caches and older clients.
    /// New code reads [`LyricLine::translations`] through
    /// [`LyricLine::translation_text`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translations: Vec<LyricTranslation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<LyricLanguage>,
    #[serde(default)]
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LyricWord {
    pub start_ms: i64,
    #[serde(default)]
    pub end_ms: Option<i64>,
    pub text: String,
}

impl LyricDoc {
    /// Folds `offset_ms` into every timestamp and clears it.
    ///
    /// `[offset:]` shifts the whole file: a positive value delays the lines, a
    /// negative one advances them. Applying it at the edge keeps `start_ms`
    /// meaning "the moment this line is on screen" for the reader and for
    /// anything else that maps a position to a line, so no consumer has to
    /// remember the offset exists. It is idempotent, which is what lets a
    /// cached document written before this existed be fixed up on read.
    pub fn apply_offset(&mut self) {
        if self.offset_ms == 0 {
            return;
        }

        let offset = self.offset_ms;
        let shift = |stamp: &mut i64| *stamp = (*stamp + offset).max(0);

        for line in &mut self.lines {
            shift(&mut line.start_ms);
            if let Some(end_ms) = line.end_ms.as_mut() {
                shift(end_ms);
            }
            for word in &mut line.words {
                shift(&mut word.start_ms);
                if let Some(end_ms) = word.end_ms.as_mut() {
                    shift(end_ms);
                }
            }
        }

        self.offset_ms = 0;
    }

    pub fn line_at(&self, position_ms: i64) -> Option<(usize, &LyricLine)> {
        let index = self
            .lines
            .partition_point(|line| line.start_ms <= position_ms);
        if index == 0 {
            None
        } else {
            Some((index - 1, &self.lines[index - 1]))
        }
    }
}

pub fn load_for_track(audio_path: &Path) -> Option<LyricDoc> {
    if let Some(doc) = load_sidecar_doc(audio_path) {
        return Some(doc);
    }

    load_embedded_for_track(audio_path)
}

/// Loads the base sidecar (`.ttml` preferred over `.lrc`) and merges
/// language-tagged siblings such as `song.zh.lrc`, `song.en.lrc`,
/// `song.ja.lrc`, `song.trans.lrc` or their `.ttml` equivalents.
///
/// The base file, when present, is always the primary track. Without a base
/// file one language-tagged sibling becomes primary and the rest attach as
/// translations; translation-only names (`trans`, `tlyric`) are never picked
/// as primary while a language-tagged sibling exists.
fn load_sidecar_doc(audio_path: &Path) -> Option<LyricDoc> {
    let parent = audio_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = audio_path.file_stem()?.to_string_lossy();
    let base_prefix = format!("{stem}.");

    let mut siblings: Vec<(SidecarTag, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some((file_stem, extension)) = name.rsplit_once('.') else {
                continue;
            };
            let extension_lower = extension.to_ascii_lowercase();
            if extension_lower != "lrc" && extension_lower != "ttml" {
                continue;
            }
            if file_stem == stem {
                continue;
            }
            let Some(tag) = file_stem.strip_prefix(&base_prefix) else {
                continue;
            };
            if let Some(role) = parse_sidecar_tag(tag) {
                siblings.push((role, path));
            }
        }
    }
    siblings.sort_by(|left, right| {
        left.0
            .rank_with_role()
            .cmp(&right.0.rank_with_role())
            .then_with(|| left.1.cmp(&right.1))
    });

    let base_doc = [
        audio_path.with_extension("ttml"),
        audio_path.with_extension("lrc"),
    ]
    .into_iter()
    .find_map(|path| path.is_file().then(|| load_sidecar_file(&path)).flatten());
    let (primary_doc, skip_sibling) = if let Some(doc) = base_doc {
        (doc, None)
    } else {
        let mut selected = None;
        for (index, (tag, path)) in siblings.iter().enumerate() {
            if tag.is_translation_role {
                continue;
            }
            if let Some(doc) = load_sidecar_file(path) {
                selected = Some((index, doc));
                break;
            }
        }
        if selected.is_none() {
            for (index, (_, path)) in siblings.iter().enumerate() {
                if let Some(doc) = load_sidecar_file(path) {
                    selected = Some((index, doc));
                    break;
                }
            }
        }
        let (index, doc) = selected?;
        (doc, Some(index))
    };

    let mut doc = primary_doc;
    for (index, (tag, path)) in siblings.iter().enumerate() {
        if Some(index) == skip_sibling {
            continue;
        }
        let Some(rows) = load_sidecar_translation_rows(path) else {
            continue;
        };
        merge_translation_rows(
            &mut doc,
            &rows,
            tag.language,
            LyricTranslationSource::Explicit,
        );
    }
    Some(doc)
}

fn load_sidecar_file(path: &Path) -> Option<LyricDoc> {
    let bytes = std::fs::read(path).ok()?;
    let text = decode_text(&bytes);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    if extension.as_deref() == Some("ttml") || looks_like_ttml(&text) {
        parse_ttml(&text, &path.to_string_lossy())
    } else {
        Some(parse_lrc(&text, &path.to_string_lossy()))
    }
}

fn load_sidecar_translation_rows(path: &Path) -> Option<Vec<TranslationRow>> {
    let bytes = std::fs::read(path).ok()?;
    let text = decode_text(&bytes);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    if extension.as_deref() == Some("ttml") || looks_like_ttml(&text) {
        let doc = parse_ttml(&text, &path.to_string_lossy())?;
        Some(translation_rows_from_doc(&doc))
    } else {
        Some(parse_translation_rows(&text))
    }
}

#[derive(Debug, Clone, Copy)]
struct SidecarTag {
    language: Option<LyricLanguage>,
    is_translation_role: bool,
    rank: u8,
}

impl SidecarTag {
    fn rank_with_role(self) -> (u8, u8) {
        (u8::from(self.is_translation_role), self.rank)
    }
}

fn parse_sidecar_tag(raw: &str) -> Option<SidecarTag> {
    let tag = raw.to_ascii_lowercase().replace('_', "-");
    let role = |language, rank| SidecarTag {
        language,
        is_translation_role: false,
        rank,
    };
    if matches!(
        tag.as_str(),
        "trans" | "translation" | "translate" | "translated" | "tlyric"
    ) {
        return Some(SidecarTag {
            language: None,
            is_translation_role: true,
            rank: 9,
        });
    }

    let language = parse_language_code(&tag);
    match language {
        Some(LyricLanguage::Zh) => Some(role(Some(LyricLanguage::Zh), 0)),
        Some(LyricLanguage::En) => Some(role(Some(LyricLanguage::En), 1)),
        Some(LyricLanguage::Ja) => Some(role(Some(LyricLanguage::Ja), 2)),
        Some(LyricLanguage::Ko) => Some(role(Some(LyricLanguage::Ko), 3)),
        Some(LyricLanguage::Other) if is_known_other_language(&tag) => {
            Some(role(Some(LyricLanguage::Other), 4))
        }
        _ => None,
    }
}

/// Generic locale tags map to `Other` too; restrict sidecar filenames to
/// known language names/codes so `song.live.lrc` or `song.old.lrc` are not
/// mistaken for translations.
fn is_known_other_language(tag: &str) -> bool {
    let base = tag.split('-').next().unwrap_or(tag);
    matches!(
        base,
        "fr" | "fra"
            | "de"
            | "deu"
            | "ger"
            | "es"
            | "spa"
            | "it"
            | "ita"
            | "pt"
            | "por"
            | "ru"
            | "rus"
            | "ar"
            | "ara"
            | "nl"
            | "nld"
            | "sv"
            | "swe"
            | "pl"
            | "pol"
            | "tr"
            | "tur"
            | "vi"
            | "vie"
            | "th"
            | "tha"
            | "id"
            | "ind"
    )
}

/// Embedded lyrics for an audio file only (no sidecar lookup). Album
/// references use this as the keeper fallback after checking the virtual
/// path's own album sidecar, avoiding lyrics from another album directory.
pub fn load_embedded_for_track(audio_path: &Path) -> Option<LyricDoc> {
    embedded::load(audio_path)
}

pub fn load_lrc(path: &Path) -> Result<LyricDoc> {
    let bytes = std::fs::read(path)?;
    let text = decode_text(&bytes);
    Ok(parse_lrc(&text, &path.to_string_lossy()))
}

pub fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return encoding_rs::UTF_16LE.decode(rest).0.into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return encoding_rs::UTF_16BE.decode(rest).0.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }

    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    let guessed = encoding.decode(bytes).0.into_owned();

    if matches!(encoding.name(), "GBK" | "gb18030" | "Big5") {
        return guessed;
    }

    if count_kana_hangul(&guessed) >= 4 {
        return guessed;
    }

    let (gb, _, gb_errors) = encoding_rs::GB18030.decode(bytes);
    if !gb_errors && has_cjk(&gb) {
        return gb.into_owned();
    }

    guessed
}

fn has_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'))
}

fn count_kana_hangul(text: &str) -> usize {
    text.chars()
        .filter(|ch| matches!(ch, '\u{3040}'..='\u{30FF}' | '\u{AC00}'..='\u{D7AF}'))
        .count()
}

pub(crate) struct RawLrcRow {
    pub start_ms: i64,
    pub text: String,
    pub words: Vec<LyricWord>,
}

/// Parses one LRC file into raw timestamped rows without grouping equal
/// timestamps. Shared by the normal parser and translation-track alignment.
pub(crate) fn parse_lrc_rows(input: &str) -> (i64, Vec<RawLrcRow>) {
    let mut offset_ms = 0;
    let mut rows = Vec::new();
    let mut timestamps = Vec::new();

    for raw in input.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix('[') {
            let first = rest.chars().next();
            let is_timestamp = first.map(|ch| ch.is_ascii_digit()).unwrap_or(false);

            if !is_timestamp {
                if let Some((meta, _)) = rest.split_once(']')
                    && let Some((key, value)) = meta.split_once(':')
                    && key.eq_ignore_ascii_case("offset")
                    && let Ok(parsed) = value.trim().parse::<i64>()
                {
                    offset_ms = parsed;
                }
                continue;
            }
        }

        let mut rest = line;
        timestamps.clear();

        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let inside = &rest[1..end];
            let Some(timestamp) = parse_timestamp(inside) else {
                break;
            };
            timestamps.push(timestamp);
            rest = &rest[end + 1..];
        }

        if timestamps.is_empty() {
            continue;
        }

        let (text, words) = parse_words(rest);

        for &start_ms in &timestamps {
            rows.push(RawLrcRow {
                start_ms,
                text: text.clone(),
                words: words.clone(),
            });
        }
    }

    rows.sort_by_key(|row| row.start_ms);
    (offset_ms, rows)
}

/// Rows with the same timestamp are one lyric group: the primary row wins and
/// the remaining rows become translations instead of zero-duration duplicates.
fn choose_primary(group: &[RawLrcRow]) -> usize {
    let mut worded = group
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.words.is_empty());
    if let Some((index, _)) = worded.next()
        && worded.next().is_none()
    {
        return index;
    }
    group
        .iter()
        .position(|row| !row.text.trim().is_empty())
        .unwrap_or(0)
}

pub fn parse_lrc(input: &str, source: &str) -> LyricDoc {
    let (offset_ms, rows) = parse_lrc_rows(input);
    let mut lines = Vec::new();
    let mut cursor = 0usize;

    while cursor < rows.len() {
        let start_ms = rows[cursor].start_ms;
        let mut end = cursor + 1;
        while end < rows.len() && rows[end].start_ms == start_ms {
            end += 1;
        }

        let group = &rows[cursor..end];
        let primary_index = choose_primary(group);
        let primary = &group[primary_index];
        let mut line = LyricLine {
            start_ms,
            end_ms: None,
            text: primary.text.clone(),
            translation: None,
            translations: Vec::new(),
            language: detect_line_language(&primary.text),
            words: primary.words.clone(),
        };

        for (index, row) in group.iter().enumerate() {
            if index == primary_index {
                continue;
            }
            let text = row.text.trim();
            if text.is_empty() || text == line.text.trim() {
                continue;
            }
            line.add_translation(
                text,
                detect_line_language(text),
                LyricTranslationSource::SameTimestamp,
            );
        }

        lines.push(line);
        cursor = end;
    }

    for index in 0..lines.len() {
        lines[index].end_ms = lines.get(index + 1).map(|line| line.start_ms);
    }

    let mut doc = LyricDoc {
        source: source.to_string(),
        format: "lrc".to_string(),
        offset_ms,
        lines,
    };
    doc.apply_offset();

    doc
}

fn parse_timestamp(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    let mut parts = value.split(':');
    let minutes_part = parts.next()?;
    let second_part = parts.next()?;
    let third_part = parts.next();
    if parts.next().is_some() {
        return None;
    }

    let minutes: i64 = minutes_part.trim().parse().ok()?;
    let (seconds_text, fraction_text) = match third_part {
        Some(fraction) => (second_part.trim(), fraction),
        None => second_part
            .split_once('.')
            .or_else(|| second_part.split_once(','))
            .unwrap_or((second_part, "")),
    };
    let seconds: i64 = seconds_text.trim().parse().ok()?;
    let fraction_ms = fraction_to_ms(fraction_text)?;

    minutes
        .checked_mul(60_000)?
        .checked_add(seconds.checked_mul(1000)?)?
        .checked_add(fraction_ms)
}

fn fraction_to_ms(fraction: &str) -> Option<i64> {
    let fraction = fraction.trim();
    if fraction.is_empty() {
        return Some(0);
    }
    if !fraction.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }

    let value: i64 = fraction.parse().ok()?;
    Some(match fraction.len() {
        0 => 0,
        1 => value * 100,
        2 => value * 10,
        3 => value,
        _ => value / 10_i64.pow((fraction.len() - 3) as u32),
    })
}

fn parse_words(rest: &str) -> (String, Vec<LyricWord>) {
    if !rest.contains('<') {
        return (rest.to_string(), Vec::new());
    }

    let mut text = String::new();
    let mut words = Vec::new();
    let mut cursor = 0;

    while let Some(relative_start) = rest[cursor..].find('<') {
        let start = cursor + relative_start;
        text.push_str(&rest[cursor..start]);

        let Some(relative_end) = rest[start..].find('>') else {
            text.push_str(&rest[start..]);
            cursor = rest.len();
            break;
        };
        let end = start + relative_end;

        let timestamp = &rest[start + 1..end];
        let next_start = rest[end + 1..]
            .find('<')
            .map(|offset| end + 1 + offset)
            .unwrap_or(rest.len());
        let word_text = rest[end + 1..next_start].to_string();
        text.push_str(&word_text);

        if let Some(start_ms) = parse_timestamp(timestamp) {
            words.push(LyricWord {
                start_ms,
                end_ms: None,
                text: word_text,
            });
        }

        cursor = next_start;
    }

    if cursor < rest.len() {
        text.push_str(&rest[cursor..]);
    }

    for index in 0..words.len() {
        words[index].end_ms = words.get(index + 1).map(|word| word.start_ms);
    }

    (text, words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_lrc() {
        let doc = parse_lrc("[ti:Test]\n[00:01.50]Hello\n[00:03.000]World\n", "test");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].start_ms, 1500);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].end_ms, Some(3000));
    }

    #[test]
    fn a_positive_offset_delays_every_line() {
        let doc = parse_lrc("[offset:500]\n[00:01.00]Hello\n[00:03.00]World\n", "test");

        // Shifted by 500ms and consumed, so nothing downstream has to know.
        assert_eq!(doc.offset_ms, 0);
        assert_eq!(doc.lines[0].start_ms, 1500);
        assert_eq!(doc.lines[0].end_ms, Some(3500));
        assert_eq!(doc.lines[1].start_ms, 3500);
    }

    #[test]
    fn a_negative_offset_advances_every_line() {
        let doc = parse_lrc("[offset:-500]\n[00:01.00]Hello\n", "test");

        assert_eq!(doc.offset_ms, 0);
        assert_eq!(doc.lines[0].start_ms, 500);
    }

    #[test]
    fn an_offset_cannot_pull_a_line_before_the_track_start() {
        let doc = parse_lrc("[offset:-5000]\n[00:01.00]Hello\n[00:03.00]World\n", "test");

        assert_eq!(doc.lines[0].start_ms, 0);
        assert_eq!(doc.lines[1].start_ms, 0);
    }

    #[test]
    fn an_offset_shifts_word_timestamps_too() {
        let doc = parse_lrc(
            "[offset:250]\n[00:01.00]<00:01.00>Hel<00:01.50>lo\n",
            "test",
        );

        assert_eq!(doc.lines[0].words[0].start_ms, 1250);
        assert_eq!(doc.lines[0].words[1].start_ms, 1750);
    }

    #[test]
    fn applying_an_already_consumed_offset_changes_nothing() {
        let mut doc = parse_lrc("[offset:500]\n[00:01.00]Hello\n", "test");
        let before = doc.lines[0].start_ms;

        doc.apply_offset();

        assert_eq!(doc.lines[0].start_ms, before);
    }

    #[test]
    fn parses_enhanced_lrc() {
        let doc = parse_lrc("[00:01.00]<00:01.00>Hel<00:01.50>lo\n", "test");
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].words.len(), 2);
        assert_eq!(doc.lines[0].words[0].start_ms, 1000);
        assert_eq!(doc.lines[0].words[1].start_ms, 1500);
    }

    #[test]
    fn decodes_gbk() {
        let (bytes, _, _) = encoding_rs::GBK.encode("你好");
        assert_eq!(decode_text(&bytes), "你好");
    }

    /// Regression: `minutes * 60_000` used to overflow, which panics with
    /// overflow checks on and wraps into a bogus timestamp without them.
    #[test]
    fn timestamp_overflow_is_rejected() {
        assert_eq!(parse_timestamp("9223372036854775807:00.00"), None);
        assert_eq!(parse_timestamp("153722867280912931:00.00"), None);
        // 153722867280912 min is the largest minute count that still fits.
        assert_eq!(
            parse_timestamp("153722867280912:00.00"),
            Some(9_223_372_036_854_720_000)
        );
        // Seconds can overflow on their own, too.
        assert_eq!(parse_timestamp("0:9223372036854776.000"), None);
    }

    #[test]
    fn same_timestamp_rows_become_primary_and_translation() {
        let doc = parse_lrc(
            "[00:01.00]Hello world\n[00:01.00]你好世界\n[00:03.00]Next\n",
            "test",
        );
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "Hello world");
        assert_eq!(doc.lines[0].language, Some(LyricLanguage::En));
        assert_eq!(doc.lines[0].end_ms, Some(3000));
        assert_eq!(doc.lines[0].translation.as_deref(), Some("你好世界"));
        assert_eq!(
            doc.lines[0].translations,
            vec![LyricTranslation {
                text: "你好世界".into(),
                language: Some(LyricLanguage::Zh),
                source: LyricTranslationSource::SameTimestamp,
            }]
        );
        assert_eq!(
            doc.line_at(1500)
                .map(|(index, line)| (index, line.text.as_str())),
            Some((0, "Hello world"))
        );
    }

    #[test]
    fn a_word_timed_row_is_the_primary_in_a_same_timestamp_group() {
        let doc = parse_lrc(
            "[00:01.00]译文\n[00:01.00]<00:01.00>Hel<00:01.50>lo\n",
            "test",
        );
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].words.len(), 2);
        assert_eq!(
            doc.lines[0].translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("译文")
        );
    }

    #[test]
    fn same_timestamp_group_keeps_all_languages() {
        let doc = parse_lrc(
            "[00:01.00]こんにちは\n[00:01.00]你好\n[00:01.00]Hello\n",
            "test",
        );
        assert_eq!(doc.lines.len(), 1);
        let line = &doc.lines[0];
        assert_eq!(line.text, "こんにちは");
        assert_eq!(line.language, Some(LyricLanguage::Ja));
        assert_eq!(line.translations.len(), 2);
        assert_eq!(
            line.translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("你好")
        );
        assert_eq!(
            line.translation_text(&[LyricLanguage::En, LyricLanguage::Zh]),
            Some("Hello")
        );
    }

    #[test]
    fn identical_same_timestamp_rows_are_not_duplicated() {
        let doc = parse_lrc("[00:01.00]Same\n[00:01.00]Same\n", "test");
        assert_eq!(doc.lines.len(), 1);
        assert!(doc.lines[0].translations.is_empty());
    }

    #[test]
    fn translation_alignment_tolerates_offsets_and_repeated_lines() {
        let mut doc = parse_lrc(
            "[00:01.00]Chorus\n[00:04.00]Verse\n[00:08.00]Chorus\n",
            "test",
        );
        let rows = parse_translation_rows("[00:01.15]副歌一\n[00:04.10]主歌\n[00:07.90]副歌二\n");
        merge_translation_rows(&mut doc, &rows, None, LyricTranslationSource::Explicit);

        let texts: Vec<Option<&str>> = doc
            .lines
            .iter()
            .map(|line| line.translation.as_deref())
            .collect();
        assert_eq!(texts, [Some("副歌一"), Some("主歌"), Some("副歌二")]);
        assert!(
            doc.lines
                .iter()
                .all(|line| line.language == Some(LyricLanguage::En))
        );
    }

    #[test]
    fn translation_alignment_skips_placeholders_and_missing_lines() {
        let mut doc = parse_lrc("[00:01.00]One\n[00:03.00]Two\n[00:05.00]Three\n", "test");
        let rows =
            parse_translation_rows("[00:01.05]一\n[00:03.05]//\n[00:05.10]三\n[00:09.00]多余\n");
        merge_translation_rows(&mut doc, &rows, None, LyricTranslationSource::Explicit);

        assert_eq!(doc.lines[0].translation.as_deref(), Some("一"));
        assert_eq!(doc.lines[1].translation, None);
        assert_eq!(doc.lines[2].translation.as_deref(), Some("三"));
    }

    #[test]
    fn translation_track_offset_is_applied() {
        let rows = parse_translation_rows("[offset:200]\n[00:01.00]你好\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].start_ms, 1200);
        assert_eq!(rows[0].language, Some(LyricLanguage::Zh));
    }

    #[test]
    fn translation_preference_skips_the_primary_language() {
        let doc = parse_lrc(
            "[00:01.00]你好\n[00:01.00]Hello\n[00:01.00]こんにちは\n",
            "test",
        );
        let line = &doc.lines[0];
        assert_eq!(line.language, Some(LyricLanguage::Zh));
        // Preferred Chinese matches the primary language and is skipped.
        assert_eq!(
            line.translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("Hello")
        );
    }

    #[test]
    fn language_detection_distinguishes_scripts() {
        assert_eq!(detect_line_language("Hello world"), Some(LyricLanguage::En));
        assert_eq!(detect_line_language("你好世界"), Some(LyricLanguage::Zh));
        assert_eq!(detect_line_language("こんにちは"), Some(LyricLanguage::Ja));
        assert_eq!(detect_line_language("雨の音"), Some(LyricLanguage::Ja));
        assert_eq!(detect_line_language("안녕하세요"), Some(LyricLanguage::Ko));
        assert_eq!(detect_line_language("♪"), None);
        assert_eq!(
            detect_document_language(["雨の音", "君の声"]),
            Some(LyricLanguage::Ja)
        );
        assert_eq!(
            detect_document_language(["你好", "再见"]),
            Some(LyricLanguage::Zh)
        );
    }

    fn temp_lyrics_dir(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("v1vid-lyrics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn language_tagged_sidecars_merge_into_the_base_sidecar() {
        let directory = temp_lyrics_dir("sidecar-merge");
        let audio = directory.join("song.flac");
        std::fs::write(&audio, b"test").unwrap();
        std::fs::write(
            directory.join("song.lrc"),
            "[00:01.00]Hello\n[00:03.00]Next\n",
        )
        .unwrap();
        std::fs::write(
            directory.join("song.zh.lrc"),
            "[00:01.01]你好\n[00:03.02]下一句\n",
        )
        .unwrap();
        std::fs::write(
            directory.join("song.ja.lrc"),
            "[00:01.00]こんにちは\n[00:03.00]次\n",
        )
        .unwrap();

        let doc = load_for_track(&audio).expect("sidecar lyrics");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(
            doc.lines[0].translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("你好")
        );
        assert_eq!(
            doc.lines[1].translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("下一句")
        );
        assert!(doc.lines[0].translations.iter().any(|item| {
            item.text == "こんにちは" && item.language == Some(LyricLanguage::Ja)
        }));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_single_language_sidecar_loads_without_a_base_file() {
        let directory = temp_lyrics_dir("sidecar-only");
        let audio = directory.join("song.flac");
        std::fs::write(&audio, b"test").unwrap();
        std::fs::write(directory.join("song.en.lrc"), "[00:01.00]Hello\n").unwrap();

        let doc = load_for_track(&audio).expect("sidecar lyrics");
        assert_eq!(doc.lines[0].text, "Hello");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn translation_placeholder_is_ignored() {
        let rows = parse_translation_rows("[00:01.00]//\n[00:01.00]Hi\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "Hi");
    }

    #[test]
    fn locale_preference_puts_system_language_first() {
        assert_eq!(
            translation_preference(Some("ja-JP")),
            vec![
                LyricLanguage::Ja,
                LyricLanguage::Zh,
                LyricLanguage::En,
                LyricLanguage::Ko,
            ]
        );
        assert_eq!(
            translation_preference(Some("fr-FR")),
            vec![
                LyricLanguage::Other,
                LyricLanguage::Zh,
                LyricLanguage::En,
                LyricLanguage::Ja,
                LyricLanguage::Ko,
            ]
        );
        assert_eq!(
            translation_preference(Some("C")),
            DEFAULT_TRANSLATION_PREFERENCE.to_vec()
        );
        assert_eq!(parse_language_code("zho"), Some(LyricLanguage::Zh));
        assert_eq!(parse_language_code("jpn"), Some(LyricLanguage::Ja));
        assert_eq!(parse_language_code("und"), None);
    }

    #[test]
    fn ttml_sidecar_loads_and_merges_language_sibling() {
        let directory = temp_lyrics_dir("ttml-sidecar");
        let audio = directory.join("song.flac");
        std::fs::write(&audio, b"test").unwrap();
        std::fs::write(
            directory.join("song.ttml"),
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xml:lang="en">
<body><div>
  <p begin="00:01.000" end="00:03.000">Hello</p>
  <p begin="00:04.000" end="00:06.000">World</p>
</div></body></tt>"#,
        )
        .unwrap();
        std::fs::write(
            directory.join("song.zh.lrc"),
            "[00:01.01]你好\n[00:04.02]世界\n",
        )
        .unwrap();

        let doc = load_for_track(&audio).expect("ttml sidecar lyrics");
        assert_eq!(doc.format, "ttml");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(
            doc.lines[0].translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("你好")
        );
        assert_eq!(
            doc.lines[1].translation_text(DEFAULT_TRANSLATION_PREFERENCE),
            Some("世界")
        );
        let _ = std::fs::remove_dir_all(&directory);
    }
}
