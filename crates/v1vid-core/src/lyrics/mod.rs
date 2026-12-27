use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use serde::{Deserialize, Serialize};

use crate::error::Result;

mod tokens;

pub use tokens::LyricToken;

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
    #[serde(default)]
    pub translation: Option<String>,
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
    let sidecar = audio_path.with_extension("lrc");
    if sidecar.is_file()
        && let Ok(doc) = load_lrc(&sidecar)
    {
        return Some(doc);
    }

    load_embedded_for_track(audio_path)
}

/// Embedded lyrics for an audio file only (no `.lrc` sidecar lookup). Album
/// references use this as the keeper fallback after checking the virtual
/// path's own album sidecar, avoiding lyrics from another album directory.
pub fn load_embedded_for_track(audio_path: &Path) -> Option<LyricDoc> {
    let tagged = lofty::read_from_path(audio_path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let text = tag
        .get_string(ItemKey::Lyrics)
        .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))?;

    if text.trim().is_empty() {
        return None;
    }

    Some(parse_lrc(text, "embedded"))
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

pub fn parse_lrc(input: &str, source: &str) -> LyricDoc {
    let mut offset_ms = 0;
    let mut lines = Vec::new();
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
            lines.push(LyricLine {
                start_ms,
                end_ms: None,
                text: text.clone(),
                translation: None,
                words: words.clone(),
            });
        }
    }

    lines.sort_by_key(|line| line.start_ms);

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
}
