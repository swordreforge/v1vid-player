//! Word-level tokens for the lyrics stage.
//!
//! Enhanced LRC already gives word timestamps. Plain LRC only gives line
//! timestamps, so the tokens here are split by script and the line duration is
//! distributed by display width. The result is deterministic: no dictionary, no
//! randomness, and the same input always produces the same boundaries.

use std::cmp::Ordering;

use crate::lyrics::LyricLine;

/// Smallest gap a derived token gets when the line is long enough to spare it.
const MIN_DWELL_MS: i64 = 60;

/// How long the final line stays on screen when the file gives no end time.
const LAST_LINE_TAIL_MS: i64 = 4_000;

/// One timed piece of a lyric line.
///
/// Tokens are contiguous: each one starts where the previous one ended, and the
/// first starts at `LyricLine::start_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricToken {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    /// The source had whitespace between this token and the one before it.
    /// CJK characters never have it unless the file put a space there, so the
    /// stage spaces Latin words and leaves ideographs flush.
    pub space_before: bool,
}

/// A token's text before timing is attached.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    text: String,
    space_before: bool,
}

impl LyricLine {
    /// Splits the line into timed tokens.
    ///
    /// Timed words from an enhanced LRC win. Text before the first word tag has
    /// no timestamp in the file, so that prefix is derived from the line start
    /// to the first word. Lines without words are split and distributed by
    /// display width.
    pub fn tokens(&self) -> Vec<LyricToken> {
        let mut tokens = self.build_tokens();
        if let Some(first) = tokens.first_mut() {
            first.space_before = false;
        }
        tokens
    }

    fn build_tokens(&self) -> Vec<LyricToken> {
        let start = self.start_ms;
        let end = self.effective_end(None);

        if self.words.is_empty() {
            return distribute(split_pieces(&self.text), start, end);
        }

        let first_word_start = self
            .words
            .iter()
            .map(|word| word.start_ms)
            .min()
            .unwrap_or(start)
            .clamp(start, end);

        let mut tokens = Vec::new();
        // Strip the timed words one by one from the end instead of building a
        // concatenated copy just to compare it with `self.text`.
        let mut prefix = self.text.as_str();
        let mut suffix_matches = true;
        for word in self.words.iter().rev() {
            match prefix.strip_suffix(word.text.as_str()) {
                Some(rest) => prefix = rest,
                None => {
                    suffix_matches = false;
                    break;
                }
            }
        }
        let prefix = if suffix_matches { prefix } else { "" };

        if !prefix.trim().is_empty() && first_word_start > start {
            tokens.extend(distribute(split_pieces(prefix), start, first_word_start));
        }

        // A space that ends the untimed prefix, or ends a word, belongs to the
        // token that follows it.
        let mut space_before = prefix.ends_with(char::is_whitespace);
        for (index, word) in self.words.iter().enumerate() {
            space_before |= word.text.starts_with(char::is_whitespace);
            let body = word.text.trim();
            if body.is_empty() {
                space_before = true;
                continue;
            }

            let word_start = word.start_ms.clamp(start, end);
            let word_end = word
                .end_ms
                .or_else(|| self.words.get(index + 1).map(|next| next.start_ms))
                .unwrap_or(end)
                .clamp(word_start, end);

            tokens.push(LyricToken {
                start_ms: word_start,
                end_ms: word_end,
                text: body.to_string(),
                space_before,
            });
            space_before = word.text.ends_with(char::is_whitespace);
        }

        if tokens.is_empty() {
            return distribute(split_pieces(&self.text), start, end);
        }

        normalize(&mut tokens, start, end);
        tokens
    }
}

impl LyricLine {
    /// The line's end, using the next line's start or a fixed tail when the
    /// file gives none. The last line of a file still gets a visible window.
    pub fn effective_end(&self, next_start: Option<i64>) -> i64 {
        self.end_ms
            .or(next_start)
            .unwrap_or_else(|| self.start_ms.saturating_add(LAST_LINE_TAIL_MS))
            .max(self.start_ms)
    }
}

/// Keeps a malformed file from producing overlapping or backwards tokens.
fn normalize(tokens: &mut [LyricToken], start: i64, end: i64) {
    let mut cursor = start;
    for token in tokens {
        token.start_ms = token.start_ms.clamp(cursor, end);
        token.end_ms = token.end_ms.clamp(token.start_ms, end);
        cursor = token.end_ms;
    }
}

fn distribute(pieces: Vec<Piece>, start: i64, end: i64) -> Vec<LyricToken> {
    if pieces.is_empty() {
        return Vec::new();
    }

    let span = (end - start).max(0);
    if span == 0 {
        return pieces
            .into_iter()
            .map(|piece| LyricToken {
                start_ms: start,
                end_ms: start,
                text: piece.text,
                space_before: piece.space_before,
            })
            .collect();
    }

    let weights: Vec<f64> = pieces.iter().map(|piece| weight(&piece.text)).collect();
    let total: f64 = weights.iter().sum::<f64>().max(f64::EPSILON);
    let minimum_total = MIN_DWELL_MS * pieces.len() as i64;

    // A line too short for the floor is shared proportionally instead of
    // overflowing the line; a long line gives every token the floor and splits
    // the remainder by width.
    let durations: Vec<f64> = if minimum_total >= span {
        weights
            .iter()
            .map(|weight| span as f64 * weight / total)
            .collect()
    } else {
        let rest = span as f64 - minimum_total as f64;
        weights
            .iter()
            .map(|weight| MIN_DWELL_MS as f64 + rest * weight / total)
            .collect()
    };

    let mut integer: Vec<i64> = durations
        .iter()
        .map(|duration| duration.floor() as i64)
        .collect();
    let mut leftover = span - integer.iter().sum::<i64>();

    if leftover > 0 {
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        order.sort_by(|&left, &right| {
            let left_fraction = durations[left] - durations[left].floor();
            let right_fraction = durations[right] - durations[right].floor();
            right_fraction
                .partial_cmp(&left_fraction)
                .unwrap_or(Ordering::Equal)
                .then(left.cmp(&right))
        });

        // Normally the leftover is below the token count. A line shorter than
        // one millisecond per token can still exceed it, so cycle the order
        // rather than dropping milliseconds.
        for step in 0..leftover {
            integer[order[step as usize % order.len()]] += 1;
        }
        leftover = 0;
    }
    debug_assert_eq!(leftover, 0);

    let mut cursor = start;
    pieces
        .into_iter()
        .zip(integer)
        .map(|(piece, duration)| {
            let token_start = cursor;
            cursor += duration;
            LyricToken {
                start_ms: token_start,
                end_ms: cursor,
                text: piece.text,
                space_before: piece.space_before,
            }
        })
        .collect()
}

/// Apportions one unit of display width per character, two per CJK character.
fn weight(text: &str) -> f64 {
    text.chars()
        .map(|ch| if is_cjk(ch) { 2.0 } else { 1.0 })
        .sum()
}

/// Splits text into words for Latin scripts and single characters for CJK.
///
/// Punctuation joins the token it follows; punctuation at the start of a line
/// waits for the next token, so `「雨」` stays one piece. Whitespace separates
/// and is remembered as `space_before` on the piece that follows it.
fn split_pieces(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut kind: Option<Kind> = None;
    let mut cjk_bases = 0usize;
    let mut pending_prefix = String::new();
    let mut space_before = false;

    for ch in text.chars() {
        if ch.is_whitespace() {
            flush(
                &mut current,
                &mut kind,
                &mut cjk_bases,
                &mut space_before,
                &mut pieces,
            );
            space_before = true;
            continue;
        }

        if is_combining(ch) {
            if current.is_empty() {
                pending_prefix.push(ch);
            } else {
                current.push(ch);
            }
            continue;
        }

        if is_cjk(ch) {
            if kind == Some(Kind::Word) || cjk_bases >= 1 {
                flush(
                    &mut current,
                    &mut kind,
                    &mut cjk_bases,
                    &mut space_before,
                    &mut pieces,
                );
            }
            if current.is_empty() && !pending_prefix.is_empty() {
                current.push_str(&std::mem::take(&mut pending_prefix));
            }
            current.push(ch);
            cjk_bases += 1;
            kind = Some(Kind::Cjk);
            continue;
        }

        if ch.is_alphanumeric() {
            if kind == Some(Kind::Cjk) {
                flush(
                    &mut current,
                    &mut kind,
                    &mut cjk_bases,
                    &mut space_before,
                    &mut pieces,
                );
            }
            if current.is_empty() && !pending_prefix.is_empty() {
                current.push_str(&std::mem::take(&mut pending_prefix));
            }
            current.push(ch);
            kind = Some(Kind::Word);
            continue;
        }

        if current.is_empty() {
            pending_prefix.push(ch);
        } else {
            current.push(ch);
        }
    }

    flush(
        &mut current,
        &mut kind,
        &mut cjk_bases,
        &mut space_before,
        &mut pieces,
    );
    if !pending_prefix.is_empty() {
        pieces.push(Piece {
            text: pending_prefix,
            space_before,
        });
    }

    pieces
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Cjk,
    Word,
}

fn flush(
    current: &mut String,
    kind: &mut Option<Kind>,
    cjk_bases: &mut usize,
    space_before: &mut bool,
    pieces: &mut Vec<Piece>,
) {
    if current.is_empty() {
        return;
    }

    pieces.push(Piece {
        text: std::mem::take(current),
        space_before: std::mem::take(space_before),
    });
    *kind = None;
    *cjk_bases = 0;
}

fn is_cjk(ch: char) -> bool {
    matches!(ch,
        // Kangxi radicals and CJK symbols other than the punctuation block,
        // which must fall through so it can attach to a neighbour.
        '\u{2E80}'..='\u{2FFF}'
        | '\u{3040}'..='\u{9FFF}'   // kana, bopomofo, ideographs
        | '\u{F900}'..='\u{FAFF}'   // compatibility ideographs
        | '\u{AC00}'..='\u{D7AF}'   // hangul syllables
        | '\u{20000}'..='\u{2FFFF}' // ideograph extensions B and beyond
    )
}

/// Combining marks and variation selectors stay with the character before them.
///
/// Covers the blocks a lyric file is likely to use. Zero-width-joiner emoji
/// sequences are not a single grapheme here; the stage splits them by character.
fn is_combining(ch: char) -> bool {
    matches!(ch,
        '\u{0300}'..='\u{036F}'
        | '\u{0483}'..='\u{0489}'
        | '\u{0591}'..='\u{05BD}'
        | '\u{05BF}'
        | '\u{05C1}'..='\u{05C2}'
        | '\u{05C4}'..='\u{05C5}'
        | '\u{05C7}'
        | '\u{0610}'..='\u{061A}'
        | '\u{064B}'..='\u{065F}'
        | '\u{0670}'
        | '\u{06D6}'..='\u{06DC}'
        | '\u{06DF}'..='\u{06E4}'
        | '\u{06E7}'..='\u{06E8}'
        | '\u{06EA}'..='\u{06ED}'
        | '\u{0900}'..='\u{0903}'
        | '\u{093A}'..='\u{094F}'
        | '\u{0951}'..='\u{0957}'
        | '\u{0962}'..='\u{0963}'
        | '\u{0E31}'
        | '\u{0E34}'..='\u{0E3A}'
        | '\u{0E47}'..='\u{0E4E}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FE20}'..='\u{FE2F}'
        | '\u{E0100}'..='\u{E01EF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::parse_lrc;

    fn line(text: &str, start: i64, end: Option<i64>) -> LyricLine {
        LyricLine {
            start_ms: start,
            end_ms: end,
            text: text.to_string(),
            ..LyricLine::default()
        }
    }

    fn texts(tokens: &[LyricToken]) -> Vec<&str> {
        tokens.iter().map(|token| token.text.as_str()).collect()
    }

    #[test]
    fn splits_latin_words_and_keeps_punctuation() {
        let tokens = line("Hello, world!", 0, Some(1_000)).tokens();

        assert_eq!(texts(&tokens), ["Hello,", "world!"]);
        assert_eq!(tokens[0].start_ms, 0);
        assert_eq!(tokens[1].end_ms, 1_000);
    }

    #[test]
    fn splits_cjk_per_character() {
        let tokens = line("雨の音", 0, Some(900)).tokens();

        assert_eq!(texts(&tokens), ["雨", "の", "音"]);
    }

    #[test]
    fn punctuation_follows_the_token_it_belongs_to() {
        let tokens = line("雨，停", 0, Some(900)).tokens();

        assert_eq!(texts(&tokens), ["雨，", "停"]);
    }

    #[test]
    fn leading_punctuation_joins_the_next_token() {
        let tokens = line("「雨」", 0, Some(900)).tokens();

        assert_eq!(texts(&tokens), ["「雨」"]);
    }

    #[test]
    fn a_combining_mark_stays_with_its_base() {
        let tokens = line("e\u{301}te", 0, Some(900)).tokens();

        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].text, "e\u{301}te");
    }

    #[test]
    fn tokens_are_contiguous_and_cover_the_line() {
        let tokens = line("夜空中最亮的星，请指引我", 1_000, Some(4_000)).tokens();

        assert_eq!(tokens[0].start_ms, 1_000);
        assert_eq!(tokens.last().unwrap().end_ms, 4_000);
        for pair in tokens.windows(2) {
            assert_eq!(pair[0].end_ms, pair[1].start_ms);
        }
        for token in &tokens {
            assert!(token.end_ms >= token.start_ms);
            assert!(token.end_ms - token.start_ms >= MIN_DWELL_MS);
        }
    }

    #[test]
    fn cjk_characters_receive_more_time_than_one_latin_character() {
        let tokens = line("雨a", 0, Some(600)).tokens();

        let cjk = tokens[0].end_ms - tokens[0].start_ms;
        let latin = tokens[1].end_ms - tokens[1].start_ms;
        assert!(cjk > latin, "{cjk} vs {latin}");
    }

    #[test]
    fn a_line_too_short_for_the_floor_is_shared_proportionally() {
        let tokens = line("a b c d", 0, Some(100)).tokens();

        assert_eq!(tokens.len(), 4);
        assert_eq!(tokens.last().unwrap().end_ms, 100);
        let total: i64 = tokens
            .iter()
            .map(|token| token.end_ms - token.start_ms)
            .sum();
        assert_eq!(total, 100);
    }

    #[test]
    fn enhanced_lrc_words_become_tokens() {
        let doc = parse_lrc(
            "[00:01.00]<00:01.00>Hel<00:01.50>lo\n[00:03.00]Next\n",
            "test",
        );
        let tokens = doc.lines[0].tokens();

        assert_eq!(texts(&tokens), ["Hel", "lo"]);
        assert_eq!(tokens[0].start_ms, 1_000);
        assert_eq!(tokens[1].start_ms, 1_500);
        assert_eq!(tokens[1].end_ms, 3_000);
    }

    #[test]
    fn text_before_the_first_word_tag_gets_a_derived_token() {
        let doc = parse_lrc("[00:01.00]Oh <00:02.00>Hi\n[00:04.00]Next\n", "test");
        let tokens = doc.lines[0].tokens();

        assert_eq!(texts(&tokens), ["Oh", "Hi"]);
        assert_eq!(tokens[0].start_ms, 1_000);
        assert_eq!(tokens[0].end_ms, 2_000);
        assert_eq!(tokens[1].end_ms, 4_000);
    }

    #[test]
    fn latin_words_remember_the_space_that_separated_them() {
        let tokens = line("Hello world", 0, Some(1_000)).tokens();

        let spaced: Vec<bool> = tokens.iter().map(|token| token.space_before).collect();
        assert_eq!(spaced, [false, true]);
    }

    #[test]
    fn cjk_characters_are_not_spaced_unless_the_source_spaced_them() {
        let plain = line("雨の音", 0, Some(900)).tokens();
        let spaced = line("雨 停", 0, Some(900)).tokens();

        assert!(plain.iter().all(|token| !token.space_before));
        assert!(spaced[1].space_before);
    }

    #[test]
    fn enhanced_words_keep_the_space_that_follows_them() {
        let doc = parse_lrc(
            "[00:01.00]<00:01.00>Hel<00:01.50>lo <00:02.00>world\n",
            "test",
        );
        let tokens = doc.lines[0].tokens();

        assert_eq!(texts(&tokens), ["Hel", "lo", "world"]);
        let spaced: Vec<bool> = tokens.iter().map(|token| token.space_before).collect();
        assert_eq!(spaced, [false, false, true]);
    }

    #[test]
    fn an_untimed_prefix_passes_its_trailing_space_to_the_first_word() {
        let doc = parse_lrc("[00:01.00]Oh <00:02.00>Hi\n[00:04.00]Next\n", "test");
        let tokens = doc.lines[0].tokens();

        assert_eq!(texts(&tokens), ["Oh", "Hi"]);
        assert!(tokens[1].space_before);
    }

    #[test]
    fn the_first_token_of_a_line_is_never_preceded_by_a_space() {
        let tokens = line("  Hello", 0, Some(1_000)).tokens();

        assert!(!tokens[0].space_before);
    }

    #[test]
    fn the_last_line_gets_a_four_second_tail() {
        let doc = parse_lrc("[00:01.00]Hi\n", "test");
        let tokens = doc.lines[0].tokens();

        assert_eq!(tokens.last().unwrap().end_ms, 5_000);
    }

    #[test]
    fn an_empty_line_has_no_tokens() {
        assert!(line("   ", 0, Some(1_000)).tokens().is_empty());
    }

    #[test]
    fn a_zero_length_line_still_yields_tokens() {
        let tokens = line("Hi", 1_000, Some(1_000)).tokens();

        assert_eq!(texts(&tokens), ["Hi"]);
        assert_eq!(tokens[0].start_ms, 1_000);
        assert_eq!(tokens[0].end_ms, 1_000);
    }
}
