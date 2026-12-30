//! Maps a playback position onto a line, a token and two progress values.
//!
//! Built once per document. The stage only reads the resulting cursor, so the
//! canvas never walks the lyric text while drawing.

use v1vid_core::lyrics::{DEFAULT_TRANSLATION_PREFERENCE, LyricDoc, LyricToken};

pub struct LineTimeline {
    pub start_ms: i64,
    pub end_ms: i64,
    pub tokens: Vec<LyricToken>,
    /// The line as one string, joined with a space where the source had
    /// whitespace. Built once with the timeline instead of on every redraw.
    text: String,
    /// The translation selected for display, built once with the timeline.
    translation: Option<String>,
    /// Fingerprint of the token texts and spacing, so the canvas layout cache
    /// notices a lyric change even when the line timing and token count match.
    layout_hash: u64,
}

impl LineTimeline {
    /// The line as text, with one space where the source had whitespace.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The selected translation for this line, if the document has one.
    pub fn translation_text(&self) -> Option<&str> {
        self.translation.as_deref()
    }

    pub(crate) fn layout_hash(&self) -> u64 {
        self.layout_hash
    }
}

fn joined_text(tokens: &[LyricToken]) -> String {
    let capacity = tokens.iter().map(|token| token.text.len()).sum::<usize>() + tokens.len();
    let mut text = String::with_capacity(capacity);
    for (index, token) in tokens.iter().enumerate() {
        if index > 0 && token.space_before {
            text.push(' ');
        }
        text.push_str(&token.text);
    }
    text
}

fn layout_hash(tokens: &[LyricToken]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for token in tokens {
        for byte in token
            .text
            .bytes()
            .chain(std::iter::once(u8::from(token.space_before)))
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

#[derive(Default)]
pub struct Timeline {
    lines: Vec<LineTimeline>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    pub line_index: usize,
    pub token_index: usize,
    pub line_progress: f32,
    pub token_progress: f32,
}

impl Timeline {
    pub fn new(doc: &LyricDoc) -> Self {
        let lines = doc
            .lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let next_start = doc.lines.get(index + 1).map(|next| next.start_ms);
                let tokens = line.tokens();
                let text = joined_text(&tokens);
                let translation = line
                    .translation_text(DEFAULT_TRANSLATION_PREFERENCE)
                    .map(str::to_string);
                let layout_hash = layout_hash(&tokens);
                LineTimeline {
                    start_ms: line.start_ms,
                    end_ms: line.effective_end(next_start),
                    tokens,
                    text,
                    translation,
                    layout_hash,
                }
            })
            .collect();

        Self { lines }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line(&self, index: usize) -> Option<&LineTimeline> {
        self.lines.get(index)
    }

    /// The most tokens any line has; zero for a document without lines.
    pub fn max_tokens(&self) -> usize {
        self.lines
            .iter()
            .map(|line| line.tokens.len())
            .max()
            .unwrap_or(0)
    }

    /// The cursor at `position_ms`, or `None` before the first line starts.
    pub fn at(&self, position_ms: i64) -> Option<Cursor> {
        let index = self
            .lines
            .partition_point(|line| line.start_ms <= position_ms);
        if index == 0 {
            return None;
        }

        let index = index - 1;
        let line = &self.lines[index];
        let line_progress = progress(line.start_ms, line.end_ms, position_ms);

        // `partition_point` returns the number of tokens that have started.
        // Before the first one (an untimed prefix or a hand-built document)
        // the cursor sits on token zero with zero progress.
        let started = line
            .tokens
            .partition_point(|token| token.start_ms <= position_ms);
        let token_index = started.saturating_sub(1);
        let token_progress = match line.tokens.get(token_index) {
            Some(token) if position_ms >= token.start_ms => {
                progress(token.start_ms, token.end_ms, position_ms)
            }
            _ => 0.0,
        };

        Some(Cursor {
            line_index: index,
            token_index,
            line_progress,
            token_progress,
        })
    }
}

fn progress(start: i64, end: i64, position: i64) -> f32 {
    let span = end - start;
    if span <= 0 {
        return if position >= end { 1.0 } else { 0.0 };
    }

    ((position - start) as f32 / span as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use v1vid_core::lyrics::parse_lrc;

    fn timeline() -> Timeline {
        let doc = parse_lrc(
            "[00:01.00]雨，停\n[00:05.00]Hello world\n[00:09.00]Last\n",
            "test",
        );
        Timeline::new(&doc)
    }

    #[test]
    fn before_the_first_line_there_is_no_cursor() {
        assert_eq!(timeline().at(0), None);
    }

    #[test]
    fn the_line_text_keeps_the_spaces_of_the_source() {
        let doc = parse_lrc("[00:01.00]Hello world\n[00:04.00]雨の音\n", "test");
        let timeline = Timeline::new(&doc);

        assert_eq!(timeline.line(0).unwrap().text(), "Hello world");
        assert_eq!(timeline.line(1).unwrap().text(), "雨の音");
    }

    #[test]
    fn the_cursor_moves_through_lines_and_tokens() {
        let timeline = timeline();

        let at_start = timeline.at(1_000).unwrap();
        assert_eq!(at_start.line_index, 0);
        assert_eq!(at_start.token_index, 0);
        assert_eq!(at_start.line_progress, 0.0);
        assert_eq!(at_start.token_progress, 0.0);

        let inside = timeline.at(3_000).unwrap();
        assert_eq!(inside.line_index, 0);
        assert_eq!(inside.line_progress, 0.5);

        let second = timeline.at(5_000).unwrap();
        assert_eq!(second.line_index, 1);
        assert_eq!(second.token_index, 0);
    }

    #[test]
    fn progress_stays_inside_the_line_between_entries() {
        let timeline = timeline();

        // 4.5 s: inside line 0's window, which runs to the next line at 5 s.
        let cursor = timeline.at(4_500).unwrap();
        assert_eq!(cursor.line_index, 0);
        assert!((cursor.line_progress - 0.875).abs() < 1e-6);
        assert_eq!(cursor.token_index, 1);
        assert!(cursor.token_progress > 0.0 && cursor.token_progress < 1.0);
    }

    #[test]
    fn the_last_line_keeps_a_window_after_its_start() {
        let timeline = timeline();
        let cursor = timeline.at(20_000).unwrap();

        assert_eq!(cursor.line_index, 2);
        assert_eq!(cursor.line_progress, 1.0);
    }

    #[test]
    fn a_line_layout_hash_changes_when_its_text_changes() {
        let first = Timeline::new(&parse_lrc("[00:01.00]Hello world\n", "a"));
        let second = Timeline::new(&parse_lrc("[00:01.00]Hello there\n", "b"));
        let first_line = first.line(0).unwrap();
        let second_line = second.line(0).unwrap();
        assert_eq!(first_line.text(), "Hello world");
        assert_ne!(first_line.layout_hash(), second_line.layout_hash());
    }

    #[test]
    fn an_empty_document_has_no_cursor() {
        let timeline = Timeline::new(&LyricDoc::default());

        assert!(timeline.is_empty());
        assert_eq!(timeline.at(1_000), None);
    }

    #[test]
    fn a_line_without_tokens_still_maps_to_it() {
        let doc = parse_lrc("[00:02.00]\n[00:04.00]Next\n", "test");
        let timeline = Timeline::new(&doc);
        let cursor = timeline.at(3_000).unwrap();

        assert_eq!(cursor.line_index, 0);
        assert_eq!(cursor.token_index, 0);
        assert_eq!(cursor.token_progress, 0.0);
    }
}
