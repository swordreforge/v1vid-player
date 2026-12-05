//! GLSL highlighting for the shader workbench editor.
//!
//! `text_editor` asks a [`Highlighter`] for one line at a time, so the lexer
//! only has to know what a pass file contains: comments, the preprocessor,
//! numbers, keywords, built-in types, the Shadertoy uniforms and calls. The
//! only state that crosses a line is an open block comment; iced feeds the
//! lines in order after `change_line`, so a stack of end-of-line states
//! reproduces it without re-lexing the file.
//!
//! A hand-written lexer rather than `iced`'s `highlighter` feature: that one
//! pulls in syntect and its grammars for a single language, and `cargo tree`
//! feeds the third-party notices.

use std::ops::Range;

use iced::advanced::text::highlighter::{self, Highlighter};
use iced::{Color, Font, Theme};

/// Token classes the editor paints differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    Comment,
    Keyword,
    Type,
    /// Shadertoy uniforms and `gl_*` built-ins, which are what a pass file
    /// reads most of the time.
    Builtin,
    Function,
    Number,
    Preprocessor,
    Constant,
}

impl Highlight {
    /// Tuned for the editor's translucent near-black background: the palettes
    /// are all built from a dark cover tint, so one fixed set works for every
    /// theme instead of washing out on a light one.
    const fn color(self) -> Color {
        match self {
            Self::Comment => Color::from_rgb8(0x7f, 0x96, 0x8a),
            Self::Keyword => Color::from_rgb8(0xff, 0x8a, 0xb8),
            Self::Type => Color::from_rgb8(0x7f, 0xc8, 0xf0),
            Self::Builtin => Color::from_rgb8(0xff, 0xc9, 0x77),
            Self::Function => Color::from_rgb8(0x9d, 0xdc, 0x8f),
            Self::Number => Color::from_rgb8(0xf2, 0xb1, 0x8a),
            Self::Preprocessor => Color::from_rgb8(0xc7, 0xa9, 0xf2),
            Self::Constant => Color::from_rgb8(0xe0, 0xa0, 0xe8),
        }
    }
}

/// Turns a token class into what `text_editor` paints.
pub fn format(highlight: &Highlight, _theme: &Theme) -> highlighter::Format<Font> {
    highlighter::Format {
        color: Some(highlight.color()),
        font: None,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Code,
    BlockComment,
}

/// Lexer state across lines: the lexical class of every line highlighted so
/// far. Its length is the next line `highlight_line` expects.
#[derive(Debug, Default)]
pub struct GlslHighlighter {
    states: Vec<State>,
}

impl Highlighter for GlslHighlighter {
    type Settings = ();
    type Highlight = Highlight;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, Highlight)>;

    fn new(_settings: &Self::Settings) -> Self {
        Self::default()
    }

    fn update(&mut self, _new_settings: &Self::Settings) {}

    fn change_line(&mut self, line: usize) {
        // Keep the states of the lines before `line`: the changed line starts
        // from whatever the previous line left behind.
        self.states.truncate(line);
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let mut state = self.states.last().copied().unwrap_or_default();
        let tokens = tokens(line, &mut state);
        self.states.push(state);
        tokens.into_iter()
    }

    fn current_line(&self) -> usize {
        self.states.len()
    }
}

const KEYWORDS: &[&str] = &[
    "if",
    "else",
    "for",
    "while",
    "do",
    "switch",
    "case",
    "default",
    "return",
    "break",
    "continue",
    "discard",
    "struct",
    "const",
    "uniform",
    "in",
    "out",
    "inout",
    "varying",
    "attribute",
    "layout",
    "precision",
    "invariant",
    "centroid",
    "flat",
    "smooth",
    "noperspective",
    "highp",
    "mediump",
    "lowp",
    "buffer",
    "shared",
    "coherent",
    "volatile",
    "restrict",
    "readonly",
    "writeonly",
];

const TYPES: &[&str] = &[
    "void", "bool", "int", "uint", "float", "double", "vec2", "vec3", "vec4", "ivec2", "ivec3",
    "ivec4", "uvec2", "uvec3", "uvec4", "bvec2", "bvec3", "bvec4", "mat2", "mat3", "mat4",
    "mat2x2", "mat2x3", "mat2x4", "mat3x2", "mat3x3", "mat3x4", "mat4x2", "mat4x3", "mat4x4",
];

/// A type written as `void mainImage(out vec4 fragColor, in vec2 fragCoord)`
/// must not be mistaken for the call after it, so types and keywords are
/// checked before the parenthesis test.
fn class_of(word: &str, line: &str, end: usize) -> Option<Highlight> {
    if word.starts_with("gl_") || is_uniform(word) {
        Some(Highlight::Builtin)
    } else if KEYWORDS.contains(&word) {
        Some(Highlight::Keyword)
    } else if TYPES.contains(&word) || is_sampler(word) {
        Some(Highlight::Type)
    } else if word == "true" || word == "false" {
        Some(Highlight::Constant)
    } else if line[end..].trim_start().starts_with('(') {
        Some(Highlight::Function)
    } else {
        None
    }
}

/// `iTime`, `iResolution`, `iChannel0..3` and the rest of the Shadertoy
/// prelude, plus the v1vid extension.
fn is_uniform(word: &str) -> bool {
    matches!(
        word,
        "iResolution"
            | "iTime"
            | "iTimeDelta"
            | "iFrame"
            | "iFrameRate"
            | "iMouse"
            | "iSampleRate"
            | "iDate"
            | "iChannelTime"
            | "iChannelResolution"
            | "iLevel"
    ) || is_channel(word)
}

fn is_channel(word: &str) -> bool {
    word.strip_prefix("iChannel")
        .is_some_and(|index| matches!(index, "0" | "1" | "2" | "3"))
}

fn is_sampler(word: &str) -> bool {
    ["sampler", "isampler", "usampler"].iter().any(|prefix| {
        word.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty())
    })
}

/// Splits one line into highlighted ranges. `state` is the lexer position at
/// the start of the line and is left as the position at its end.
fn tokens(line: &str, state: &mut State) -> Vec<(Range<usize>, Highlight)> {
    let mut tokens: Vec<(Range<usize>, Highlight)> = Vec::new();
    let mut i = 0;

    while i < line.len() {
        if *state == State::BlockComment {
            match line[i..].find("*/") {
                Some(end) => {
                    let stop = i + end + 2;
                    tokens.push((i..stop, Highlight::Comment));
                    i = stop;
                    *state = State::Code;
                }
                None => {
                    tokens.push((i..line.len(), Highlight::Comment));
                    i = line.len();
                }
            }
            continue;
        }

        let rest = &line[i..];
        let c = rest.chars().next().expect("index is on a char boundary");

        if rest.starts_with("//") {
            tokens.push((i..line.len(), Highlight::Comment));
            break;
        }
        if let Some(body) = rest.strip_prefix("/*") {
            match body.find("*/") {
                Some(end) => {
                    let stop = i + 2 + end + 2;
                    tokens.push((i..stop, Highlight::Comment));
                    i = stop;
                }
                None => {
                    tokens.push((i..line.len(), Highlight::Comment));
                    i = line.len();
                    *state = State::BlockComment;
                }
            }
            continue;
        }
        // Only a `#` that opens the line is a directive; a stray one inside an
        // expression is not GLSL to begin with.
        if c == '#' && line[..i].trim().is_empty() {
            tokens.push((i..line.len(), Highlight::Preprocessor));
            break;
        }
        if c.is_ascii_digit() || (c == '.' && next_is_digit(line, i)) {
            let stop = number_end(line, i);
            tokens.push((i..stop, Highlight::Number));
            i = stop;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let stop = ident_end(line, i);
            let word = &line[i..stop];
            if let Some(class) = class_of(word, line, stop) {
                tokens.push((i..stop, class));
            }
            i = stop;
            continue;
        }

        // Punctuation and any non-ASCII text keep the editor's default colour.
        i += c.len_utf8();
    }

    tokens
}

fn next_is_digit(line: &str, index: usize) -> bool {
    line[index..]
        .chars()
        .nth(1)
        .is_some_and(|next| next.is_ascii_digit())
}

fn ident_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    end
}

/// Consumes a numeric literal, including the `0x`/`0b` prefixes, a `u`/`f`
/// suffix and an exponent sign.
fn number_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    let mut end = start;
    while end < bytes.len() {
        let byte = bytes[end];
        let exponent_sign =
            matches!(byte, b'+' | b'-') && end > start && matches!(bytes[end - 1], b'e' | b'E');
        if byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || exponent_sign {
            end += 1;
        } else {
            break;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Highlights every line of `source` and returns the tokens of line
    /// `index`, the way `text_editor` feeds them.
    fn tokens_at(source: &str, index: usize) -> Vec<(Range<usize>, Highlight)> {
        let mut highlighter = GlslHighlighter::new(&());
        let mut found = Vec::new();
        for (line, text) in source.lines().enumerate() {
            let tokens: Vec<_> = highlighter.highlight_line(text).collect();
            if line == index {
                found = tokens;
            }
        }
        found
    }

    fn class_of_token(source: &str, index: usize, text: &str) -> Option<Highlight> {
        let line = source.lines().nth(index).expect("line exists");
        tokens_at(source, index)
            .into_iter()
            .find(|(range, _)| &line[range.clone()] == text)
            .map(|(_, class)| class)
    }

    #[test]
    fn a_signature_is_split_into_keyword_type_and_call() {
        let source = "void mainImage(out vec4 fragColor, in vec2 fragCoord) {}";

        assert_eq!(
            class_of_token(source, 0, "void"),
            Some(Highlight::Type),
            "void is a type"
        );
        assert_eq!(
            class_of_token(source, 0, "mainImage"),
            Some(Highlight::Function),
            "an identifier before a parenthesis is a call"
        );
        assert_eq!(
            class_of_token(source, 0, "out"),
            Some(Highlight::Keyword),
            "`out` must not be read as a call"
        );
        assert_eq!(class_of_token(source, 0, "vec4"), Some(Highlight::Type));
        assert_eq!(
            class_of_token(source, 0, "fragCoord"),
            None,
            "a parameter keeps the default colour"
        );
    }

    #[test]
    fn the_shadertoy_uniforms_are_their_own_class() {
        let source = "vec2 uv = iMouse.xy / iResolution.xy + iChannel3.rgba * iTime;";

        for uniform in ["iMouse", "iResolution", "iChannel3", "iTime"] {
            assert_eq!(
                class_of_token(source, 0, uniform),
                Some(Highlight::Builtin),
                "{uniform} should be a builtin"
            );
        }
        assert_eq!(
            class_of_token(source, 0, "iChannel4"),
            None,
            "only the four channels exist"
        );

        let clock = "o = vec4(iTimeDelta, iFrameRate, iSampleRate, iDate.x);";
        for uniform in ["iTimeDelta", "iFrameRate", "iSampleRate", "iDate"] {
            assert_eq!(
                class_of_token(clock, 0, uniform),
                Some(Highlight::Builtin),
                "{uniform} should be a builtin"
            );
        }
    }

    #[test]
    fn numbers_keep_their_exponent_and_suffix() {
        let source = "float x = 1.0e-5 + 0xffu + .25 * 2.0f;";
        let line = source;
        let numbers: Vec<&str> = tokens_at(source, 0)
            .into_iter()
            .filter(|(_, class)| *class == Highlight::Number)
            .map(|(range, _)| &line[range])
            .collect();

        assert_eq!(numbers, ["1.0e-5", "0xffu", ".25", "2.0f"]);
    }

    #[test]
    fn a_block_comment_continues_on_the_next_line() {
        let source = "/* 起点\n   仍在注释 */\nfloat x;";

        let first: Vec<_> = tokens_at(source, 0);
        assert_eq!(first.len(), 1, "the whole first line is a comment");
        assert_eq!(
            &source.lines().next().unwrap()[first[0].0.clone()],
            "/* 起点"
        );

        let second: Vec<_> = tokens_at(source, 1);
        assert_eq!(
            second
                .iter()
                .filter(|(_, class)| *class == Highlight::Comment)
                .count(),
            1
        );
        assert_eq!(
            &source.lines().nth(1).unwrap()[second[0].0.clone()],
            "   仍在注释 */",
            "the comment ends on the closing marker"
        );

        let third = tokens_at(source, 2);
        assert!(
            third.iter().all(|(_, class)| *class != Highlight::Comment),
            "a closed comment does not leak: {third:?}"
        );
        assert_eq!(
            class_of_token(source, 2, "float"),
            Some(Highlight::Type),
            "code after the comment is highlighted again"
        );
    }

    #[test]
    fn re_highlighting_a_line_keeps_the_open_comment() {
        let mut highlighter = GlslHighlighter::new(&());
        for line in ["/* 开始", "中间", "结束 */"] {
            let _ = highlighter.highlight_line(line).count();
        }

        // The editor only re-feeds lines from the one that changed; the state
        // left by the line before it has to survive.
        highlighter.change_line(1);
        let tokens: Vec<_> = highlighter.highlight_line("改过的一行").collect();
        assert_eq!(
            tokens,
            vec![(0.."改过的一行".len(), Highlight::Comment)],
            "line 1 is still inside the block comment"
        );
    }

    #[test]
    fn a_line_comment_does_not_leak_down() {
        let source = "// iTime is not code\niTime;";
        let comment = tokens_at(source, 0);
        assert_eq!(comment.len(), 1);
        assert_eq!(comment[0].1, Highlight::Comment);
        assert_eq!(
            class_of_token(source, 1, "iTime"),
            Some(Highlight::Builtin),
            "the next line is code again"
        );
    }

    #[test]
    fn a_directive_is_one_preprocessor_token() {
        let source = "  #define TAU 6.28318530718";
        let tokens = tokens_at(source, 0);
        assert_eq!(
            tokens.len(),
            1,
            "the whole directive is one token: {tokens:?}"
        );
        assert_eq!(tokens[0].1, Highlight::Preprocessor);
        assert_eq!(&source[2..], &source[tokens[0].0.clone()]);
    }

    #[test]
    fn non_ascii_comment_offsets_stay_on_char_boundaries() {
        let source = "vec3 a; // 颜色 🎨";
        for (range, class) in tokens_at(source, 0) {
            assert!(
                source.is_char_boundary(range.start) && source.is_char_boundary(range.end),
                "{class:?} range {range:?} splits a character"
            );
        }
        assert_eq!(
            class_of_token(source, 0, "// 颜色 🎨"),
            Some(Highlight::Comment)
        );
    }

    #[test]
    fn every_class_has_its_own_colour() {
        let classes = [
            Highlight::Comment,
            Highlight::Keyword,
            Highlight::Type,
            Highlight::Builtin,
            Highlight::Function,
            Highlight::Number,
            Highlight::Preprocessor,
            Highlight::Constant,
        ];
        let mut seen: Vec<Color> = Vec::new();
        for class in classes {
            let color = class.color();
            assert!(!seen.contains(&color), "{class:?} repeats a colour");
            seen.push(color);
        }
        assert_eq!(seen.len(), classes.len());
    }
}
