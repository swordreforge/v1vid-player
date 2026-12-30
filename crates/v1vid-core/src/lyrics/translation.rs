//! Language hints, translation records and timing alignment for lyric tracks.
//!
//! A lyric line carries its primary text plus a list of translations. Sources
//! that know the role (separate online tracks, language-tagged sidecars) attach
//! translations directly; same-timestamp rows in one LRC file are grouped and
//! the first row is kept as the primary line. Separate tracks are aligned by
//! order and timestamp tolerance instead of exact timestamp equality so small
//! offsets and repeated chorus timestamps do not pair the wrong lines.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{LyricDoc, LyricLine};

/// Broad language buckets used to pick a translation and to compare scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricLanguage {
    Zh,
    Ja,
    Ko,
    En,
    Other,
}

impl LyricLanguage {
    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::En => "en",
            Self::Other => "other",
        }
    }
}

/// Preferred display languages when a line carries several translations.
///
/// The UI is Chinese-first; callers that need another order can pass their own
/// slice to [`LyricLine::translation_text`]. A translation whose language
/// matches the primary line is skipped while another language exists.
pub const DEFAULT_TRANSLATION_PREFERENCE: &[LyricLanguage] = &[
    LyricLanguage::Zh,
    LyricLanguage::En,
    LyricLanguage::Ja,
    LyricLanguage::Ko,
];

/// Maps a BCP-47 tag, ISO-639-2 code or a common language name to a bucket.
///
/// Unknown but valid languages map to [`LyricLanguage::Other`] so a fallback
/// preference still has something to match; unknown/undetermined codes are
/// `None`.
pub fn parse_language_code(value: &str) -> Option<LyricLanguage> {
    let tag = value.trim().to_ascii_lowercase().replace('_', "-");
    if tag.is_empty() {
        return None;
    }
    let base = tag.split('-').next().unwrap_or(tag.as_str());
    match base {
        "zh" | "zho" | "chi" | "cn" | "chs" | "cht" | "chinese" => Some(LyricLanguage::Zh),
        "ja" | "jpn" | "jp" | "japanese" => Some(LyricLanguage::Ja),
        "ko" | "kor" | "kr" | "korean" => Some(LyricLanguage::Ko),
        "en" | "eng" | "english" => Some(LyricLanguage::En),
        "und" | "zxx" | "xxx" | "c" | "posix" => None,
        _ => Some(LyricLanguage::Other),
    }
}

/// Preferred translation display order for a system locale.
///
/// The system language comes first, followed by the Chinese-first sensible
/// fallback. A locale without a usable language (C/POSIX) gets the default.
pub fn translation_preference(locale: Option<&str>) -> Vec<LyricLanguage> {
    let mut preferred = Vec::with_capacity(DEFAULT_TRANSLATION_PREFERENCE.len() + 1);
    if let Some(language) = locale.and_then(parse_language_code) {
        preferred.push(language);
    }
    for language in DEFAULT_TRANSLATION_PREFERENCE {
        if !preferred.contains(language) {
            preferred.push(*language);
        }
    }
    preferred
}

/// Process-wide preference derived from the operating system locale.
///
/// Cached because views run per frame and the locale does not change while a
/// process is alive.
pub fn system_translation_preference() -> &'static [LyricLanguage] {
    static PREFERENCE: OnceLock<Vec<LyricLanguage>> = OnceLock::new();
    PREFERENCE.get_or_init(|| translation_preference(sys_locale::get_locale().as_deref()))
}

/// Where a translation came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricTranslationSource {
    /// A separate role-aware track: online `trans`, a language-tagged sidecar,
    /// or an explicit translation tag.
    #[default]
    Explicit,
    /// Another row with the same timestamp in one LRC file.
    SameTimestamp,
}

/// One translation attached to a lyric line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricTranslation {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<LyricLanguage>,
    #[serde(default)]
    pub source: LyricTranslationSource,
}

impl LyricLine {
    /// Adds a non-empty translation unless the exact text is already present.
    ///
    /// `translation` (the old single-translation field) mirrors the first
    /// translation so old cache entries and older clients still see one.
    pub fn add_translation(
        &mut self,
        text: &str,
        language: Option<LyricLanguage>,
        source: LyricTranslationSource,
    ) {
        let text = text.trim();
        if text.is_empty() || self.translations.iter().any(|item| item.text == text) {
            return;
        }
        self.translations.push(LyricTranslation {
            text: text.to_string(),
            language,
            source,
        });
        if self
            .translation
            .as_deref()
            .is_none_or(|existing| existing.trim().is_empty())
        {
            self.translation = Some(text.to_string());
        }
    }

    /// Picks the translation to show under this line.
    ///
    /// Explicit preference order wins, then the first translation in a
    /// different language than the primary line, then any translation. The
    /// legacy single `translation` field is the fallback for old cache entries
    /// and hand-built documents.
    pub fn translation_text(&self, preferred: &[LyricLanguage]) -> Option<&str> {
        for language in preferred {
            if Some(*language) == self.language {
                continue;
            }
            if let Some(text) = self
                .translations
                .iter()
                .filter(|item| item.language == Some(*language))
                .map(|item| item.text.trim())
                .find(|text| !text.is_empty())
            {
                return Some(text);
            }
        }

        if let Some(text) = self
            .translations
            .iter()
            .map(|item| (item.language, item.text.trim()))
            .find(|(language, text)| !text.is_empty() && *language != self.language)
            .map(|(_, text)| text)
        {
            return Some(text);
        }

        self.translations
            .iter()
            .map(|item| item.text.trim())
            .find(|text| !text.is_empty())
            .or_else(|| {
                self.translation
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
    }
}

#[derive(Default)]
struct ScriptCounts {
    han: usize,
    kana: usize,
    hangul: usize,
    latin: usize,
    other: usize,
}

fn count_scripts(text: &str) -> ScriptCounts {
    let mut counts = ScriptCounts::default();
    for ch in text.chars() {
        if is_kana(ch) {
            counts.kana += 1;
        } else if is_hangul(ch) {
            counts.hangul += 1;
        } else if is_han(ch) {
            counts.han += 1;
        } else if is_latin(ch) {
            counts.latin += 1;
        } else if ch.is_alphabetic() {
            counts.other += 1;
        }
    }
    counts
}

fn is_kana(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9D}')
}

fn is_hangul(ch: char) -> bool {
    matches!(ch, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7AF}')
}

fn is_han(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2FFFF}'
    )
}

fn is_latin(ch: char) -> bool {
    ch.is_ascii_alphabetic()
        || matches!(
            ch,
            '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}' | '\u{FF21}'..='\u{FF3A}' | '\u{FF41}'..='\u{FF5A}'
        )
}

/// Script-based language hint for one line or fragment.
///
/// Kana wins over Han so Japanese lines with kanji are not mistaken for
/// Chinese. A Han-only Japanese line is indistinguishable from Chinese here;
/// document-level detection uses the kana ratio instead.
pub fn detect_line_language(text: &str) -> Option<LyricLanguage> {
    let counts = count_scripts(text);
    if counts.kana > 0 {
        Some(LyricLanguage::Ja)
    } else if counts.hangul > 0 {
        Some(LyricLanguage::Ko)
    } else if counts.han > 0 {
        Some(LyricLanguage::Zh)
    } else if counts.latin > 0 {
        Some(LyricLanguage::En)
    } else if counts.other > 0 {
        Some(LyricLanguage::Other)
    } else {
        None
    }
}

/// Document-level language hint used for a whole translation track.
pub fn detect_document_language<'a>(
    texts: impl IntoIterator<Item = &'a str>,
) -> Option<LyricLanguage> {
    let mut totals = ScriptCounts::default();
    for text in texts {
        let counts = count_scripts(text);
        totals.han += counts.han;
        totals.kana += counts.kana;
        totals.hangul += counts.hangul;
        totals.latin += counts.latin;
        totals.other += counts.other;
    }

    if totals.kana > 0 && totals.kana * 8 >= totals.han {
        Some(LyricLanguage::Ja)
    } else if totals.hangul > 0
        && totals.hangul * 2 >= totals.han
        && totals.hangul * 2 >= totals.latin
    {
        Some(LyricLanguage::Ko)
    } else if totals.han > 0 && totals.han * 2 >= totals.latin {
        Some(LyricLanguage::Zh)
    } else if totals.latin > 0 {
        Some(LyricLanguage::En)
    } else if totals.other > 0 {
        Some(LyricLanguage::Other)
    } else {
        None
    }
}

/// One translation-track row before alignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TranslationRow {
    pub start_ms: i64,
    pub text: String,
    pub language: Option<LyricLanguage>,
}

/// Flattens a parsed document's primary lines into translation-track rows.
pub(crate) fn translation_rows_from_doc(doc: &LyricDoc) -> Vec<TranslationRow> {
    doc.lines
        .iter()
        .filter_map(|line| {
            let text = line.text.trim();
            if text.is_empty() || text == "//" {
                return None;
            }
            Some(TranslationRow {
                start_ms: line.start_ms,
                text: text.to_string(),
                language: line.language.or_else(|| detect_line_language(text)),
            })
        })
        .collect()
}

/// Parses an LRC translation track into flat timed rows, preserving duplicate
/// timestamps so the aligner can choose between them by order.
pub(crate) fn parse_translation_rows(input: &str) -> Vec<TranslationRow> {
    let (offset_ms, mut rows) = super::parse_lrc_rows(input);
    for row in &mut rows {
        row.start_ms = (row.start_ms + offset_ms).max(0);
    }
    rows.sort_by_key(|row| row.start_ms);

    rows.into_iter()
        .filter_map(|row| {
            let text = row.text.trim();
            if text.is_empty() || text == "//" {
                return None;
            }
            Some(TranslationRow {
                start_ms: row.start_ms,
                text: text.to_string(),
                language: detect_line_language(text),
            })
        })
        .collect()
}

const ALIGN_TOLERANCE_MS: i64 = 500;
const ALIGN_SCORE_BASE: i32 = 1_000;
const MAX_ALIGN_CELLS: usize = 4_000_000;

fn pair_score(primary_ms: i64, translation_ms: i64) -> Option<i32> {
    let diff = primary_ms.abs_diff(translation_ms);
    i64::try_from(diff)
        .ok()
        .filter(|diff| *diff <= ALIGN_TOLERANCE_MS)
        .map(|diff| ALIGN_SCORE_BASE - diff as i32)
}

/// Aligns translation rows to primary lines by order and timestamp tolerance.
///
/// Returns `(primary_index, translation_index)` pairs in order. Matches must
/// stay monotonic, so repeated chorus timestamps pair with the matching
/// occurrence instead of the first candidate found. Empty or placeholder rows
/// have already been filtered out and simply shift the candidate sequence.
fn align_rows(doc: &LyricDoc, rows: &[TranslationRow]) -> Vec<(usize, usize)> {
    let m = doc.lines.len();
    let n = rows.len();
    if m == 0 || n == 0 {
        return Vec::new();
    }
    if m.saturating_mul(n) > MAX_ALIGN_CELLS {
        return align_rows_greedy(doc, rows);
    }

    let stride = n + 1;
    let mut scores = vec![0i32; (m + 1) * stride];
    // 1 = skip primary, 2 = skip translation, 3 = match
    let mut choices = vec![0u8; (m + 1) * stride];

    for i in 1..=m {
        let line_start = doc.lines[i - 1].start_ms;
        for j in 1..=n {
            let up = scores[(i - 1) * stride + j];
            let left = scores[i * stride + j - 1];
            let diag = pair_score(line_start, rows[j - 1].start_ms)
                .map(|score| scores[(i - 1) * stride + j - 1] + score);

            let (best, choice) = match diag {
                Some(diag) if diag > up.max(left) => (diag, 3),
                _ if left > up => (left, 2),
                _ => (up, 1),
            };
            scores[i * stride + j] = best;
            choices[i * stride + j] = choice;
        }
    }

    let mut matches = Vec::new();
    let mut i = m;
    let mut j = n;
    while i > 0 && j > 0 {
        match choices[i * stride + j] {
            3 => {
                matches.push((i - 1, j - 1));
                i -= 1;
                j -= 1;
            }
            2 => j -= 1,
            1 => i -= 1,
            _ => break,
        }
    }
    matches.reverse();
    matches
}

fn align_rows_greedy(doc: &LyricDoc, rows: &[TranslationRow]) -> Vec<(usize, usize)> {
    let mut matches = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < doc.lines.len() && j < rows.len() {
        let primary = doc.lines[i].start_ms;
        let translation = rows[j].start_ms;
        if pair_score(primary, translation).is_some() {
            matches.push((i, j));
            i += 1;
            j += 1;
        } else if primary < translation {
            i += 1;
        } else {
            j += 1;
        }
    }
    matches
}

/// Merges a separate translation track into `doc`.
pub(crate) fn merge_translation_rows(
    doc: &mut LyricDoc,
    rows: &[TranslationRow],
    language_hint: Option<LyricLanguage>,
    source: LyricTranslationSource,
) {
    if rows.is_empty() || doc.lines.is_empty() {
        return;
    }

    let track_language = language_hint
        .or_else(|| detect_document_language(rows.iter().map(|row| row.text.as_str())));
    let matches = align_rows(doc, rows);
    for (line_index, row_index) in matches {
        let row = &rows[row_index];
        let language = track_language.or(row.language);
        doc.lines[line_index].add_translation(&row.text, language, source);
    }
}
