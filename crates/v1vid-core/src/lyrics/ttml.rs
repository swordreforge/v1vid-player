//! TTML/AMLL lyric parsing.
//!
//! Supports line timing and timed word spans, inline `ttm:role="x-translation"`
//! translations with optional `xml:lang`, separate translation `<p>` elements,
//! and ignores `x-bg` background vocals and `x-roman` romanization. The parser
//! is deliberately conservative: malformed timestamps or XML are skipped
//! instead of guessing a timeline.

use roxmltree::{Document, Node};

use super::translation::TranslationRow;
use super::{
    LyricDoc, LyricLine, LyricTranslationSource, LyricWord, detect_line_language,
    merge_translation_rows, parse_language_code,
};
use crate::error::{Error, Result};

/// A lyric sidecar larger than this is not a normal TTML document.
const MAX_TTML_BYTES: usize = 8 * 1024 * 1024;

/// Whether text looks like a TTML document rather than LRC.
pub fn looks_like_ttml(input: &str) -> bool {
    let trimmed = input.trim_start_matches('\u{feff}').trim_start();
    trimmed.starts_with('<') && trimmed.contains("<tt")
}

#[derive(Debug, Clone)]
struct TextPiece {
    text: String,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
}

/// Parses TTML lyric text into the shared lyric document model.
///
/// Returns `None` when the input is not XML, has no `<tt>` root, or contains
/// no timed lyric lines.
pub fn parse_ttml(input: &str, source: &str) -> Option<LyricDoc> {
    if input.len() > MAX_TTML_BYTES {
        return None;
    }
    let document = Document::parse(input).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "tt" {
        return None;
    }

    let mut lines = Vec::new();
    let mut standalone_translations: Vec<TranslationRow> = Vec::new();

    for paragraph in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "p")
    {
        let roles = node_roles(paragraph);
        if roles.background || roles.roman {
            continue;
        }
        let Some(start_ms) = attr_local(paragraph, "begin").and_then(parse_ttml_time) else {
            continue;
        };
        let end_ms = paragraph_end(paragraph, start_ms);

        if roles.translation {
            let mut text = String::new();
            collect_plain_text(paragraph, &mut text);
            let text = text.trim().to_string();
            if !text.is_empty() {
                let language = own_language(paragraph).or_else(|| detect_line_language(&text));
                standalone_translations.push(TranslationRow {
                    start_ms,
                    text,
                    language,
                });
            }
            continue;
        }

        let mut text = String::new();
        let mut pieces = Vec::new();
        let mut translations: Vec<(String, Option<super::LyricLanguage>)> = Vec::new();
        collect_primary_children(paragraph, None, &mut text, &mut pieces, &mut translations);
        let text = collapse_spaces(&text);
        let language = inherited_language(paragraph).or_else(|| detect_line_language(&text));
        let words = timed_words(&pieces, &text, end_ms);

        if text.is_empty() && translations.is_empty() {
            continue;
        }

        let mut line = LyricLine {
            start_ms,
            end_ms,
            text,
            translation: None,
            translations: Vec::new(),
            language,
            words,
        };
        for (translation, language) in translations {
            line.add_translation(&translation, language, LyricTranslationSource::Explicit);
        }
        lines.push(line);
    }

    if lines.is_empty() {
        return None;
    }
    lines.sort_by_key(|line| line.start_ms);
    for index in 0..lines.len() {
        let next_start = lines.get(index + 1).map(|line| line.start_ms);
        if lines[index]
            .end_ms
            .is_none_or(|end| end < lines[index].start_ms)
        {
            lines[index].end_ms = next_start;
        }
    }

    let mut doc = LyricDoc {
        source: source.to_string(),
        format: "ttml".to_string(),
        offset_ms: 0,
        lines,
    };
    if !standalone_translations.is_empty() {
        standalone_translations.sort_by_key(|row| row.start_ms);
        let common_language = standalone_translations
            .first()
            .and_then(|row| row.language)
            .filter(|language| {
                standalone_translations
                    .iter()
                    .all(|row| row.language == Some(*language))
            });
        merge_translation_rows(
            &mut doc,
            &standalone_translations,
            common_language,
            LyricTranslationSource::Explicit,
        );
    }
    Some(doc)
}

fn attr_local<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == name)
        .map(|attribute| attribute.value())
}

fn parse_language_tag(value: &str) -> Option<super::LyricLanguage> {
    parse_language_code(value)
}

fn inherited_language(node: Node<'_, '_>) -> Option<super::LyricLanguage> {
    node.ancestors()
        .filter(|ancestor| ancestor.is_element())
        .find_map(|ancestor| attr_local(ancestor, "lang").and_then(parse_language_tag))
}

fn own_language(node: Node<'_, '_>) -> Option<super::LyricLanguage> {
    attr_local(node, "lang").and_then(parse_language_tag)
}

#[derive(Debug, Clone, Copy, Default)]
struct Roles {
    translation: bool,
    background: bool,
    roman: bool,
}

fn node_roles(node: Node<'_, '_>) -> Roles {
    let mut roles = Roles::default();
    let Some(value) = attr_local(node, "role") else {
        return roles;
    };
    for role in value.split_whitespace() {
        match role.to_ascii_lowercase().as_str() {
            "x-translation" => roles.translation = true,
            "x-bg" => roles.background = true,
            "x-roman" => roles.roman = true,
            _ => {}
        }
    }
    roles
}

fn paragraph_end(node: Node<'_, '_>, start_ms: i64) -> Option<i64> {
    if let Some(end_ms) = attr_local(node, "end").and_then(parse_ttml_time) {
        return Some(end_ms);
    }
    attr_local(node, "dur")
        .and_then(parse_ttml_time)
        .and_then(|duration| start_ms.checked_add(duration))
}

fn collect_primary_children(
    node: Node<'_, '_>,
    inherited_timing: Option<(i64, Option<i64>)>,
    text: &mut String,
    pieces: &mut Vec<TextPiece>,
    translations: &mut Vec<(String, Option<super::LyricLanguage>)>,
) {
    for child in node.children() {
        if child.is_text() {
            if let Some(chunk) = normalize_ttml_text(child.text().unwrap_or("")) {
                push_piece(text, pieces, &chunk, inherited_timing);
            }
            continue;
        }
        if !child.is_element() {
            continue;
        }

        let roles = node_roles(child);
        if roles.background || roles.roman {
            continue;
        }
        if roles.translation {
            let mut translation = String::new();
            collect_plain_text(child, &mut translation);
            let translation = collapse_spaces(&translation);
            if !translation.is_empty() {
                let language = own_language(child).or_else(|| detect_line_language(&translation));
                if let Some((existing, _)) = translations
                    .iter_mut()
                    .find(|(_, existing_language)| *existing_language == language)
                {
                    if !existing.is_empty() {
                        existing.push(' ');
                    }
                    existing.push_str(&translation);
                } else {
                    translations.push((translation, language));
                }
            }
            continue;
        }

        if child.tag_name().name() == "br" {
            push_piece(text, pieces, " ", inherited_timing);
            continue;
        }

        let own_timing = attr_local(child, "begin")
            .and_then(parse_ttml_time)
            .map(|start| (start, paragraph_end(child, start)));
        let timing = own_timing.or(inherited_timing);
        collect_primary_children(child, timing, text, pieces, translations);
    }
}

fn collect_plain_text(node: Node<'_, '_>, out: &mut String) {
    for child in node.children() {
        if child.is_text() {
            if let Some(chunk) = normalize_ttml_text(child.text().unwrap_or("")) {
                out.push_str(&chunk);
            }
        } else if child.is_element() {
            collect_plain_text(child, out);
        }
    }
}

fn push_piece(
    text: &mut String,
    pieces: &mut Vec<TextPiece>,
    chunk: &str,
    timing: Option<(i64, Option<i64>)>,
) {
    if chunk.trim().is_empty() && chunk == " " {
        if text.ends_with(' ') {
            return;
        }
        if let Some(last) = pieces.last_mut() {
            last.text.push(' ');
            text.push(' ');
            return;
        }
    }
    let chunk = if chunk.starts_with(' ') && text.ends_with(' ') {
        chunk.trim_start_matches(' ')
    } else {
        chunk
    };
    if chunk.is_empty() {
        return;
    }
    text.push_str(chunk);
    pieces.push(TextPiece {
        text: chunk.to_string(),
        start_ms: timing.map(|(start, _)| start),
        end_ms: timing.and_then(|(_, end)| end),
    });
}

fn collapse_spaces(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

/// Collapses XML whitespace and drops pretty-print indentation.
fn normalize_ttml_text(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if raw.chars().all(char::is_whitespace) {
        if raw.contains(['\n', '\r', '\t']) {
            return None;
        }
        return Some(" ".to_string());
    }
    let mut out = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    Some(out)
}

fn timed_words(pieces: &[TextPiece], line_text: &str, line_end: Option<i64>) -> Vec<LyricWord> {
    if pieces.is_empty() || pieces.iter().any(|piece| piece.start_ms.is_none()) {
        return Vec::new();
    }
    let concatenated: String = pieces.iter().map(|piece| piece.text.as_str()).collect();
    if concatenated.trim() != line_text {
        return Vec::new();
    }

    let mut pieces = pieces.to_vec();
    if let Some(first) = pieces.first_mut() {
        first.text = first.text.trim_start().to_string();
    }
    if let Some(last) = pieces.last_mut() {
        last.text = last.text.trim_end().to_string();
    }
    pieces.retain(|piece| !piece.text.is_empty());
    if pieces
        .iter()
        .map(|piece| piece.text.as_str())
        .collect::<String>()
        != line_text
    {
        return Vec::new();
    }

    let mut words = Vec::with_capacity(pieces.len());
    for (index, piece) in pieces.iter().enumerate() {
        let Some(start_ms) = piece.start_ms else {
            return Vec::new();
        };
        let end_ms = piece
            .end_ms
            .or_else(|| pieces.get(index + 1).and_then(|next| next.start_ms))
            .or(line_end);
        words.push(LyricWord {
            start_ms,
            end_ms,
            text: piece.text.clone(),
        });
    }
    words
}

fn parse_digits(value: &str) -> Option<i64> {
    if value.is_empty() || !value.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn fraction_millis(fraction: &str) -> Option<i64> {
    if fraction.is_empty() || !fraction.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let mut value = 0i64;
    for index in 0..3 {
        value = value * 10
            + fraction
                .as_bytes()
                .get(index)
                .map(|byte| i64::from(byte - b'0'))
                .unwrap_or(0);
    }
    Some(value)
}

fn parse_clock_seconds(value: &str) -> Option<(i64, i64)> {
    let (seconds, fraction) = value
        .split_once('.')
        .or_else(|| value.split_once(','))
        .unwrap_or((value, ""));
    let seconds = parse_digits(seconds)?;
    if seconds >= 60 {
        return None;
    }
    let millis = if fraction.is_empty() {
        0
    } else {
        fraction_millis(fraction)?
    };
    Some((seconds, millis))
}

fn parse_decimal_scaled(value: &str, scale: i64) -> Option<i64> {
    let (integer, fraction) = value
        .split_once('.')
        .or_else(|| value.split_once(','))
        .unwrap_or((value, ""));
    let integer = parse_digits(integer)?;
    let millis = if fraction.is_empty() {
        0
    } else {
        fraction_millis(fraction)?
    };
    let whole = integer.checked_mul(scale)?;
    let fractional = millis.checked_mul(scale)?.checked_div(1_000)?;
    whole.checked_add(fractional)
}

/// Parses TTML clock-time (`hh:mm:ss.mmm`, `mm:ss.mmm`) and offset-time
/// (`1.5s`, `500ms`, `2m`, `1h`) values into milliseconds.
pub fn parse_ttml_time(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    for (suffix, scale) in [("ms", 1i64), ("s", 1_000), ("m", 60_000), ("h", 3_600_000)] {
        if let Some(number) = text.strip_suffix(suffix) {
            return parse_decimal_scaled(number, scale);
        }
    }

    let parts: Vec<&str> = text.split(':').collect();
    match parts.as_slice() {
        [minutes, seconds] => {
            let minutes = parse_digits(minutes)?;
            let (seconds, millis) = parse_clock_seconds(seconds)?;
            minutes
                .checked_mul(60_000)?
                .checked_add(seconds.checked_mul(1_000)?)?
                .checked_add(millis)
        }
        [hours, minutes, seconds] => {
            let hours = parse_digits(hours)?;
            let minutes = parse_digits(minutes)?;
            if minutes >= 60 {
                return None;
            }
            let (seconds, millis) = parse_clock_seconds(seconds)?;
            hours
                .checked_mul(3_600_000)?
                .checked_add(minutes.checked_mul(60_000)?)?
                .checked_add(seconds.checked_mul(1_000)?)?
                .checked_add(millis)
        }
        _ => None,
    }
}

/// Loads a TTML lyric sidecar and decodes UTF-8/UTF-16/legacy text first.
pub fn load_ttml(path: &std::path::Path) -> Result<LyricDoc> {
    let bytes = std::fs::read(path)?;
    let text = super::decode_text(&bytes);
    parse_ttml(&text, &path.to_string_lossy())
        .ok_or_else(|| Error::Lyrics("invalid TTML lyrics".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_words_translation_and_ignores_background_and_roman() {
        let input = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"
    xmlns:ttm="http://www.w3.org/ns/ttml#metadata"
    xml:lang="ja">
  <body><div>
    <p begin="00:00:01.000" end="00:00:03.500">
      <span begin="00:00:01.000" end="00:00:01.500">こんにちは</span><span begin="00:00:01.500" end="00:00:03.500">世界</span>
      <span ttm:role="x-translation" xml:lang="zh-Hans">你好世界</span>
      <span ttm:role="x-roman">konnichiwa sekai</span>
    </p>
    <p begin="00:00:04.000" end="00:00:06.000" xml:lang="en">Hello <span ttm:role="x-bg">(oh)</span> world</p>
  </div></body>
</tt>"#;
        let doc = parse_ttml(input, "test").expect("ttml");
        assert_eq!(doc.format, "ttml");
        assert_eq!(doc.lines.len(), 2);

        let first = &doc.lines[0];
        assert_eq!(first.start_ms, 1_000);
        assert_eq!(first.end_ms, Some(3_500));
        assert_eq!(first.text, "こんにちは世界");
        assert_eq!(first.language, Some(super::super::LyricLanguage::Ja));
        assert_eq!(first.words.len(), 2);
        assert_eq!(first.words[0].text, "こんにちは");
        assert_eq!(first.words[0].start_ms, 1_000);
        assert_eq!(first.words[0].end_ms, Some(1_500));
        assert_eq!(first.words[1].text, "世界");
        assert_eq!(first.words[1].end_ms, Some(3_500));
        assert_eq!(first.translations.len(), 1);
        assert_eq!(first.translations[0].text, "你好世界");
        assert_eq!(
            first.translations[0].language,
            Some(super::super::LyricLanguage::Zh)
        );

        let second = &doc.lines[1];
        assert_eq!(second.text, "Hello world");
        assert_eq!(second.language, Some(super::super::LyricLanguage::En));
        assert!(second.words.is_empty());
    }

    #[test]
    fn separate_translation_paragraph_attaches_to_the_primary_line() {
        let input = r#"<tt xmlns="http://www.w3.org/ns/ttml"
    xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
  <body><div>
    <p begin="00:00:01.000" end="00:00:03.000">Hello</p>
    <p begin="00:00:01.000" end="00:00:03.000" ttm:role="x-translation" xml:lang="zh">你好</p>
    <p begin="00:00:04.000" end="00:00:05.000">Next</p>
  </div></body>
</tt>"#;
        let doc = parse_ttml(input, "test").expect("ttml");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(
            doc.lines[0].translations[0].language,
            Some(super::super::LyricLanguage::Zh)
        );
        assert_eq!(doc.lines[1].text, "Next");
    }

    #[test]
    fn parses_clock_and_offset_time_values() {
        assert_eq!(parse_ttml_time("00:01:02.500"), Some(62_500));
        assert_eq!(parse_ttml_time("1:02.5"), Some(62_500));
        assert_eq!(parse_ttml_time("1.5s"), Some(1_500));
        assert_eq!(parse_ttml_time("500ms"), Some(500));
        assert_eq!(parse_ttml_time("2m"), Some(120_000));
        assert_eq!(parse_ttml_time("1h"), Some(3_600_000));
        assert_eq!(parse_ttml_time("1:60.000"), None);
        assert_eq!(parse_ttml_time("bad"), None);
    }

    #[test]
    fn rejects_malformed_or_untimed_ttml() {
        assert!(parse_ttml("<tt><body><div>", "test").is_none());
        assert!(parse_ttml("<not-ttml/>", "test").is_none());
        assert!(parse_ttml("<tt><body><p>no time</p></body></tt>", "test").is_none());
        assert!(looks_like_ttml("<tt xmlns=\"x\"></tt>"));
        assert!(!looks_like_ttml("[00:01.00]hello"));
    }
}
