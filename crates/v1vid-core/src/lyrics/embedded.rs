//! Embedded lyric extraction from audio tags.
//!
//! ID3v2 can carry several `USLT` frames, one per language/description. Lofty
//! preserves them as separate `UnsyncLyrics` items with a language code, so a
//! file can contain the original track plus one or more translations. The first
//! track matching the file's `language` tag (or the first non-translation
//! description) is the primary line; the rest are aligned as translations.

use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::{ItemKey, Tag};

use super::translation::translation_rows_from_doc;
use super::ttml::{looks_like_ttml, parse_ttml};
use super::{
    LyricDoc, LyricTranslationSource, merge_translation_rows, parse_language_code, parse_lrc,
    parse_translation_rows,
};

struct EmbeddedTrack {
    text: String,
    language: Option<super::LyricLanguage>,
    description: String,
}

struct ParsedTrack {
    doc: LyricDoc,
    text: String,
    language: Option<super::LyricLanguage>,
    description: String,
}

/// Reads embedded LRC/TTML lyrics from the file's primary tag and merges any
/// additional multi-language USLT/Vorbis lyric tracks as translations.
pub(super) fn load(audio_path: &Path) -> Option<LyricDoc> {
    let tagged = lofty::read_from_path(audio_path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    doc_from_tag(tag)
}

fn doc_from_tag(tag: &Tag) -> Option<LyricDoc> {
    let tag_language = tag
        .get_string(ItemKey::Language)
        .and_then(parse_language_code);

    let mut tracks = Vec::new();
    for item in tag.items() {
        if !matches!(item.key(), ItemKey::Lyrics | ItemKey::UnsyncLyrics) {
            continue;
        }
        let Some(text) = item.value().text() else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        if tracks
            .iter()
            .any(|track: &EmbeddedTrack| track.text == text)
        {
            continue;
        }
        let language = language_from_lang_bytes(*item.lang()).or(tag_language);
        tracks.push(EmbeddedTrack {
            text: text.to_string(),
            language,
            description: item.description().to_string(),
        });
    }

    if tracks.is_empty() {
        return None;
    }

    let mut parsed = Vec::new();
    for track in tracks {
        let Some(doc) = parse_embedded_text(&track.text) else {
            continue;
        };
        parsed.push(ParsedTrack {
            doc,
            text: track.text,
            language: track.language,
            description: track.description,
        });
    }
    if parsed.is_empty() {
        return None;
    }

    let primary_index = choose_primary(&parsed, tag_language);
    let mut primary = std::mem::take(&mut parsed[primary_index].doc);

    for (index, track) in parsed.iter().enumerate() {
        if index == primary_index {
            continue;
        }
        let rows = if track.doc.format == "ttml" {
            translation_rows_from_doc(&track.doc)
        } else {
            parse_translation_rows(&track.text)
        };
        merge_translation_rows(
            &mut primary,
            &rows,
            track.language,
            LyricTranslationSource::Explicit,
        );
    }

    Some(primary)
}

fn parse_embedded_text(text: &str) -> Option<LyricDoc> {
    let doc = if looks_like_ttml(text) {
        parse_ttml(text, "embedded")?
    } else {
        parse_lrc(text, "embedded")
    };
    (!doc.lines.is_empty()).then_some(doc)
}

fn choose_primary(tracks: &[ParsedTrack], tag_language: Option<super::LyricLanguage>) -> usize {
    if let Some(index) = tracks.iter().position(|track| track.doc.format == "ttml") {
        return index;
    }
    if let Some(language) = tag_language
        && let Some(index) = tracks
            .iter()
            .position(|track| track.language == Some(language))
    {
        return index;
    }
    tracks
        .iter()
        .position(|track| !is_translation_description(&track.description))
        .unwrap_or(0)
}

fn is_translation_description(description: &str) -> bool {
    let lower = description.to_ascii_lowercase();
    lower.contains("trans")
        || lower.contains("roman")
        || description.contains('译')
        || description.contains('譯')
        || description.contains("翻")
}

fn language_from_lang_bytes(lang: [u8; 3]) -> Option<super::LyricLanguage> {
    let code = std::str::from_utf8(&lang).ok()?.trim_matches('\0').trim();
    if code.is_empty() {
        return None;
    }
    parse_language_code(code)
}

/// Exposed for tests that want to verify multi-USLT extraction without a
/// physical audio container.
#[cfg(test)]
pub(crate) fn parse_tag(tag: &Tag) -> Option<LyricDoc> {
    doc_from_tag(tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use id3::TagLike;
    use lofty::tag::{ItemValue, TagItem, TagType};

    fn uslt(language: [u8; 3], description: &str, text: &str) -> TagItem {
        let mut item = TagItem::new(ItemKey::UnsyncLyrics, ItemValue::Text(text.to_string()));
        item.set_lang(language);
        item.set_description(description.to_string());
        item
    }

    #[test]
    fn multiple_uslt_frames_split_original_and_translation() {
        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::Language, "jpn".to_string());
        // Add the translation first to make sure language selection, not tag
        // item order, picks the primary track.
        tag.push(uslt(
            *b"zho",
            "translation",
            "[00:01.00]你好\n[00:05.00]再见\n",
        ));
        tag.push(uslt(
            *b"jpn",
            "",
            "[00:01.00]こんにちは\n[00:05.00]さようなら\n",
        ));

        let doc = parse_tag(&tag).expect("embedded lyrics");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "こんにちは");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(doc.lines[1].translation.as_deref(), Some("再见"));
        assert_eq!(
            doc.lines[0].translation_text(&[super::super::LyricLanguage::Zh]),
            Some("你好")
        );
    }

    #[test]
    fn embedded_ttml_lyrics_are_detected_in_tags() {
        let mut tag = Tag::new(TagType::Id3v2);
        tag.push(uslt(
            *b"jpn",
            "",
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xml:lang="ja">
<body><div><p begin="00:01.000" end="00:03.000">こんにちは</p></div></body></tt>"#,
        ));
        let doc = parse_tag(&tag).expect("ttml embedded lyrics");
        assert_eq!(doc.format, "ttml");
        assert_eq!(doc.lines[0].text, "こんにちは");
    }

    #[test]
    fn loads_multiple_uslt_frames_from_an_mp3_file() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tag_test.mp3");
        let directory = std::env::temp_dir().join(format!("v1vid-uslt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("song.mp3");
        std::fs::copy(&source, &path).unwrap();

        let mut tag = id3::Tag::new();
        tag.add_frame(id3::frame::Lyrics {
            lang: "jpn".into(),
            description: String::new(),
            text: "[00:01.00]こんにちは\n".into(),
        });
        tag.add_frame(id3::frame::Lyrics {
            lang: "zho".into(),
            description: "translation".into(),
            text: "[00:01.00]你好\n".into(),
        });
        tag.write_to_path(&path, id3::Version::Id3v24).unwrap();

        let doc = load(&path).expect("embedded lyrics");
        assert_eq!(doc.lines[0].text, "こんにちは");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("你好"));
        let _ = std::fs::remove_dir_all(&directory);
    }
}
