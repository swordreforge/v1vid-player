//! Minimal CUE sheet parser, enough for whole-file albums.
//!
//! Only the sheet that actually describes spans of one file matters here: a
//! single `FILE` directive with two or more `TRACK` sections, each pointing at
//! an `INDEX 01` offset inside that file. Multi-file sheets ("tracks+.cue"
//! rips) describe one track per file and add nothing on top of reading the
//! files themselves, so they are parsed and then left alone.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use crate::error::Result;

/// One `TRACK` section.
pub struct CueTrack {
    pub number: u32,
    pub title: Option<String>,
    pub performer: Option<String>,
    /// `INDEX 01` (or `INDEX 00` when the track has no index 01).
    pub start_ms: u64,
    pub replaygain_gain: Option<f32>,
    pub replaygain_peak: Option<f32>,
}

/// One `FILE` section.
pub struct CueFile {
    /// The `FILE` argument exactly as written, still relative in most sheets.
    pub name: String,
    pub tracks: Vec<CueTrack>,
}

/// A parsed sheet: disc-level metadata plus one or more file sections.
pub struct CueSheet {
    pub title: Option<String>,
    pub performer: Option<String>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
    pub files: Vec<CueFile>,
}

impl CueSheet {
    /// The whole-file album this sheet describes, if it describes one.
    pub fn spans(&self) -> Option<&CueFile> {
        match self.files.as_slice() {
            [file] if file.tracks.len() >= 2 => Some(file),
            _ => None,
        }
    }
}

pub fn parse(bytes: &[u8]) -> Option<CueSheet> {
    let text = decode(bytes)?;
    parse_str(&text)
}

/// Cue sheets are all ASCII except for the titles, which are UTF-8 from modern
/// rippers and GBK/GB18030 from older Chinese ones.
fn decode(bytes: &[u8]) -> Option<String> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_string()),
        Err(_) => {
            let (text, _, had_errors) = encoding_rs::GB18030.decode(bytes);
            (!had_errors).then(|| text.into_owned())
        }
    }
}

pub fn parse_str(text: &str) -> Option<CueSheet> {
    let mut sheet = CueSheet {
        title: None,
        performer: None,
        year: None,
        genre: None,
        album_gain: None,
        album_peak: None,
        files: Vec::new(),
    };

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let (keyword, rest) = match line.split_once(char::is_whitespace) {
            Some((keyword, rest)) => (keyword, rest.trim()),
            None => (line, ""),
        };

        match keyword {
            word if word.eq_ignore_ascii_case("FILE") => {
                if let Some(name) = file_argument(rest) {
                    sheet.files.push(CueFile {
                        name,
                        tracks: Vec::new(),
                    });
                }
            }
            word if word.eq_ignore_ascii_case("TRACK") => {
                let Some(file) = sheet.files.last_mut() else {
                    continue;
                };
                let number = rest
                    .split_whitespace()
                    .next()
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(file.tracks.len() as u32 + 1);
                file.tracks.push(CueTrack {
                    number,
                    title: None,
                    performer: None,
                    start_ms: 0,
                    replaygain_gain: None,
                    replaygain_peak: None,
                });
            }
            word if word.eq_ignore_ascii_case("TITLE") => match current_track(&mut sheet) {
                Some(track) => track.title = Some(clean_value(rest)),
                None => sheet.title = Some(clean_value(rest)),
            },
            word if word.eq_ignore_ascii_case("PERFORMER") => match current_track(&mut sheet) {
                Some(track) => track.performer = Some(clean_value(rest)),
                None => sheet.performer = Some(clean_value(rest)),
            },
            word if word.eq_ignore_ascii_case("INDEX") => {
                let Some(track) = current_track(&mut sheet) else {
                    continue;
                };
                let mut parts = rest.split_whitespace();
                let index = parts.next().and_then(|value| value.parse::<u32>().ok());
                let position = parts.next().and_then(parse_position_ms);
                match (index, position) {
                    // INDEX 01 is the track start; INDEX 00 only matters when
                    // the sheet omits INDEX 01 (pregap-only remasters).
                    (Some(1), Some(ms)) => track.start_ms = ms,
                    (Some(0), Some(ms)) if track.start_ms == 0 => track.start_ms = ms,
                    _ => {}
                }
            }
            word if word.eq_ignore_ascii_case("REM") => apply_rem(&mut sheet, rest),
            _ => {}
        }
    }

    if sheet.files.is_empty() || sheet.files.iter().all(|file| file.tracks.is_empty()) {
        return None;
    }

    Some(sheet)
}

fn current_track(sheet: &mut CueSheet) -> Option<&mut CueTrack> {
    sheet.files.last_mut()?.tracks.last_mut()
}

fn apply_rem(sheet: &mut CueSheet, rest: &str) {
    let (key, value) = match rest.split_once(char::is_whitespace) {
        Some((key, value)) => (key, value.trim()),
        None => (rest, ""),
    };

    match key {
        word if word.eq_ignore_ascii_case("DATE") => sheet.year = parse_year(value),
        word if word.eq_ignore_ascii_case("GENRE") => sheet.genre = Some(clean_value(value)),
        word if word.eq_ignore_ascii_case("REPLAYGAIN_ALBUM_GAIN") => {
            sheet.album_gain = parse_gain(value);
        }
        word if word.eq_ignore_ascii_case("REPLAYGAIN_ALBUM_PEAK") => {
            sheet.album_peak = parse_gain(value);
        }
        word if word.eq_ignore_ascii_case("REPLAYGAIN_TRACK_GAIN") => {
            if let Some(track) = current_track(sheet) {
                track.replaygain_gain = parse_gain(value);
            }
        }
        word if word.eq_ignore_ascii_case("REPLAYGAIN_TRACK_PEAK") => {
            if let Some(track) = current_track(sheet) {
                track.replaygain_peak = parse_gain(value);
            }
        }
        _ => {}
    }
}

/// `mm:ss:ff`, with 75 frames per second.
pub fn parse_position_ms(value: &str) -> Option<u64> {
    let mut parts = value.split(':');
    let minutes: u64 = parts.next()?.trim().parse().ok()?;
    let seconds: u64 = parts.next()?.trim().parse().ok()?;
    let frames: u64 = parts.next()?.trim().parse().ok()?;
    if seconds >= 60 || frames >= 75 {
        return None;
    }

    minutes
        .checked_mul(60_000)?
        .checked_add(seconds * 1_000)?
        .checked_add(frames * 1_000 / 75)
}

/// `FILE "name" WAVE` — returns the name with the surrounding quotes removed.
fn file_argument(rest: &str) -> Option<String> {
    if let Some(start) = rest.find('"')
        && let Some(length) = rest[start + 1..].find('"')
    {
        return Some(rest[start + 1..start + 1 + length].to_string());
    }

    let name = rest.split_whitespace().next()?;
    (!name.is_empty()).then(|| name.to_string())
}

fn clean_value(value: &str) -> String {
    value.trim().trim_matches('"').trim().to_string()
}

fn parse_year(value: &str) -> Option<i32> {
    let start = value.find(|ch: char| ch.is_ascii_digit())?;
    let rest = &value[start..];
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len())
        .min(4);
    rest[..end].parse().ok()
}

fn parse_gain(value: &str) -> Option<f32> {
    value.split_whitespace().next()?.parse().ok()
}

/// Where the `FILE` of a span sheet lives.
///
/// The name is relative to the sheet in almost every real-world rip; Windows
/// separators show up too. When the literal name is missing the sheet is
/// still useful if the directory holds exactly one audio file with the sheet's
/// own stem, or exactly one audio file at all.
pub fn resolve_media(cue_path: &Path, name: &str) -> Option<PathBuf> {
    let directory = cue_path.parent()?;
    let relative = if name.contains('\\') {
        Cow::Owned(name.replace('\\', "/"))
    } else {
        Cow::Borrowed(name)
    };
    let direct = directory.join(relative.as_ref());
    if direct.is_file() {
        return Some(direct);
    }

    let stem = cue_path.file_stem()?.to_str()?;
    let mut only_audio = None;
    let mut audio_count = 0usize;

    for entry in std::fs::read_dir(directory).ok()?.flatten() {
        let path = entry.path();
        if !path.is_file() || !crate::scan::is_audio(&path) {
            continue;
        }

        audio_count += 1;
        if path
            .file_stem()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(stem))
        {
            return Some(path);
        }
        if audio_count == 1 {
            only_audio = Some(path);
        }
    }

    // A directory with a single audio file is unambiguous even when the sheet
    // names it differently.
    if audio_count == 1 { only_audio } else { None }
}

/// Expand a parsed sheet into one `(start_ms, end_ms)` span per track.
///
/// The last track ends at `media_duration_ms`; a sheet whose offsets run past
/// the media is rejected instead of producing negative or empty spans.
pub fn spans(file: &CueFile, media_duration_ms: u64) -> Option<Vec<(u64, u64)>> {
    let mut spans = Vec::with_capacity(file.tracks.len());

    for (index, track) in file.tracks.iter().enumerate() {
        let end = match file.tracks.get(index + 1) {
            Some(next) => next.start_ms,
            None => media_duration_ms,
        };

        if end <= track.start_ms || end > media_duration_ms {
            return None;
        }

        spans.push((track.start_ms, end));
    }

    Some(spans)
}

pub fn load(path: &Path) -> Result<Option<CueSheet>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    Ok(parse(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE_FILE: &str = "\
REM GENRE Rock
REM DATE 1969 (Reissue 1973)
PERFORMER \"The Beatles\"
TITLE \"Abbey Road\"
FILE \"The Beatles - Abbey Road.wv\" WAVE
  TRACK 01 AUDIO
    TITLE \"Come Together\"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE \"Something\"
    INDEX 01 04:20:40
  TRACK 03 AUDIO
    TITLE \"Maxwell's Silver Hammer\"
    INDEX 01 07:23:28
";

    #[test]
    fn position_uses_seventy_five_frames_per_second() {
        assert_eq!(parse_position_ms("00:00:00"), Some(0));
        assert_eq!(parse_position_ms("04:20:40"), Some(260_533));
        assert_eq!(parse_position_ms("46:55:00"), Some(2_815_000));
        assert_eq!(parse_position_ms("00:60:00"), None);
        assert_eq!(parse_position_ms("00:00:75"), None);
    }

    #[test]
    fn whole_file_sheet_becomes_spans() {
        let sheet = parse_str(WHOLE_FILE).unwrap();
        assert_eq!(sheet.year, Some(1969));
        assert_eq!(sheet.genre.as_deref(), Some("Rock"));
        assert_eq!(sheet.performer.as_deref(), Some("The Beatles"));
        assert_eq!(sheet.title.as_deref(), Some("Abbey Road"));

        let file = sheet.spans().unwrap();
        assert_eq!(file.name, "The Beatles - Abbey Road.wv");
        let spans = spans(file, 2_842_796).unwrap();
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0], (0, 260_533));
        assert_eq!(spans[1], (260_533, 443_373));
        assert_eq!(spans[2], (443_373, 2_842_796));
    }

    #[test]
    fn multi_file_sheet_is_not_a_span_sheet() {
        let sheet = parse_str(
            "PERFORMER \"fripSide\"
FILE \"01 only my railgun.flac\" WAVE
  TRACK 01 AUDIO
    TITLE \"only my railgun\"
    INDEX 01 00:00:00
FILE \"02 late in autumn.flac\" WAVE
  TRACK 02 AUDIO
    TITLE \"late in autumn\"
    INDEX 01 00:00:00
",
        )
        .unwrap();
        assert_eq!(sheet.files.len(), 2);
        assert!(sheet.spans().is_none());
    }

    #[test]
    fn single_track_sheet_is_not_a_span_sheet() {
        let sheet = parse_str(
            "FILE \"a.flac\" WAVE
  TRACK 01 AUDIO
    INDEX 01 00:00:00
",
        )
        .unwrap();
        assert!(sheet.spans().is_none());
    }

    #[test]
    fn replaygain_and_pregap_index_are_read() {
        let sheet = parse_str(
            "REM REPLAYGAIN_ALBUM_GAIN -12.23 dB
REM REPLAYGAIN_ALBUM_PEAK 1.000000
FILE \"a.flac\" WAVE
  TRACK 01 AUDIO
    REM REPLAYGAIN_TRACK_GAIN -13.24 dB
    REM REPLAYGAIN_TRACK_PEAK 0.980000
    INDEX 00 00:00:00
    INDEX 01 00:02:00
  TRACK 02 AUDIO
    INDEX 01 03:00:00
",
        )
        .unwrap();

        assert_eq!(sheet.album_gain, Some(-12.23));
        assert_eq!(sheet.album_peak, Some(1.0));
        let file = sheet.spans().unwrap();
        assert_eq!(file.tracks[0].replaygain_gain, Some(-13.24));
        assert_eq!(file.tracks[0].replaygain_peak, Some(0.98));
        assert_eq!(file.tracks[0].start_ms, 2_000);
    }

    #[test]
    fn resolve_media_falls_back_to_a_single_audio_file() {
        let directory =
            std::env::temp_dir().join(format!("v1vid-cue-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let sheet = directory.join("sheet.cue");
        let audio = directory.join("track.flac");
        let other = directory.join("other.flac");
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(&other, b"audio").unwrap();

        assert_eq!(
            resolve_media(&sheet, "missing.flac"),
            None,
            "two audio files make the fallback ambiguous"
        );
        std::fs::remove_file(&other).unwrap();
        assert_eq!(resolve_media(&sheet, "missing.flac"), Some(audio));
        assert_eq!(
            resolve_media(&sheet, "track.flac"),
            Some(directory.join("track.flac"))
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn mixed_case_keywords_parse_without_uppercasing() {
        let sheet = parse_str(
            "rem date 1999 (2004)\nFILE \"a.wv\" WAVE\n  Track 01 Audio\n    Title \"One\"\n    Index 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 01:00:00\n",
        )
        .unwrap();
        assert_eq!(sheet.year, Some(1999));
        let file = sheet.spans().unwrap();
        assert_eq!(file.tracks[0].title.as_deref(), Some("One"));
    }

    #[test]
    fn gbk_sheet_is_decoded() {
        let text = "PERFORMER \"周杰伦\"
TITLE \"范特西\"
FILE \"a.wv\" WAVE
  TRACK 01 AUDIO
    TITLE \"爱在西元前\"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE \"爸我回来了\"
    INDEX 01 03:00:00
";
        let (encoded, _, _) = encoding_rs::GB18030.encode(text);
        let sheet = parse(encoded.as_ref()).unwrap();
        assert_eq!(sheet.title.as_deref(), Some("范特西"));
        assert_eq!(
            sheet.spans().unwrap().tracks[0].title.as_deref(),
            Some("爱在西元前")
        );
    }

    #[test]
    fn spans_running_past_the_media_are_rejected() {
        let sheet = parse_str(
            "FILE \"a.wv\" WAVE
  TRACK 01 AUDIO
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    INDEX 01 03:00:00
",
        )
        .unwrap();
        assert!(spans(sheet.spans().unwrap(), 120_000).is_none());
    }

    /// Regression: an archive-sized minute count used to overflow `u64`.
    #[test]
    fn position_overflow_is_rejected() {
        assert_eq!(parse_position_ms("18446744073709551615:00:00"), None);
        assert_eq!(parse_position_ms("307445734561826:00:00"), None);
        // 307445734561825 min still fits in a u64 milliseconds count.
        assert_eq!(
            parse_position_ms("307445734561825:00:00"),
            Some(18_446_744_073_709_500_000)
        );
    }
}
