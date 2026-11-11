use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use serde::{Deserialize, Serialize};

use crate::error::Result;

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
        let mut timestamps = Vec::new();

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

        for start_ms in timestamps {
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

    LyricDoc {
        source: source.to_string(),
        format: "lrc".to_string(),
        offset_ms,
        lines,
    }
}

fn parse_timestamp(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() < 2 {
        return None;
    }

    let minutes: i64 = parts[0].trim().parse().ok()?;

    if parts.len() == 2 {
        let seconds_part = parts[1];
        let (seconds_text, fraction_text) = seconds_part
            .split_once('.')
            .or_else(|| seconds_part.split_once(','))
            .unwrap_or((seconds_part, ""));
        let seconds: i64 = seconds_text.trim().parse().ok()?;
        let fraction_ms = fraction_to_ms(fraction_text)?;
        return Some(minutes * 60_000 + seconds * 1000 + fraction_ms);
    }

    if parts.len() == 3 {
        let seconds: i64 = parts[1].trim().parse().ok()?;
        let fraction_ms = fraction_to_ms(parts[2])?;
        return Some(minutes * 60_000 + seconds * 1000 + fraction_ms);
    }

    None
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

        if let Some(start_ms) = parse_timestamp(timestamp) {
            words.push(LyricWord {
                start_ms,
                end_ms: None,
                text: word_text.clone(),
            });
        }

        text.push_str(&word_text);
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
        let doc = parse_lrc(
            "[ti:Test]\n[offset:100]\n[00:01.50]Hello\n[00:03.000]World\n",
            "test",
        );
        assert_eq!(doc.offset_ms, 100);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].start_ms, 1500);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].end_ms, Some(3000));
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
}
