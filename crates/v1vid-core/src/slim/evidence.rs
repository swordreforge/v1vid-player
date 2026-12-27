//! Metadata, quality and conflict evidence for slimming candidates.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use crate::api::dto::{SlimEntry, SlimNote, VocalSource};
use crate::model::Track;
use crate::variant::{QualityPreference, compare_quality, quality_label};
use v1vid_tool::vocal::VocalClass;

#[derive(Debug, Clone)]
pub(crate) struct SlimTrack {
    pub track: Track,
    pub actual_size: u64,
    pub vocal_class: Option<VocalClass>,
    pub vocal_source: Option<VocalSource>,
    pub metadata_score: u32,
    /// `(device, inode)` on Unix; `None` elsewhere.
    pub inode: Option<(u64, u64)>,
}

impl SlimTrack {
    pub(crate) fn entry(&self, keeper: bool, spectral_ceiling_khz: Option<f32>) -> SlimEntry {
        SlimEntry {
            path: self.track.path.clone(),
            title: self.track.title.clone(),
            artist: self.track.artist.clone(),
            album: self.track.album.clone(),
            quality_label: quality_label(&self.track),
            duration_ms: self.track.duration_ms,
            size: self.actual_size,
            codec: self.track.codec.clone(),
            bitrate: self.track.bitrate,
            sample_rate: self.track.sample_rate,
            channels: self.track.channels,
            track_no: self.track.track_no,
            disc_no: self.track.disc_no,
            has_cover: has_cover(&self.track),
            vocal_class: self.vocal_class.map(|class| class.as_str().to_string()),
            vocal_source: self.vocal_source.map(|source| source.as_str().to_string()),
            spectral_ceiling_khz,
            quality_hint: spectral_ceiling_khz
                .and_then(|ceiling| quality_hint(&self.track, ceiling)),
            keeper,
        }
    }
}

fn quality_hint(track: &Track, ceiling_khz: f32) -> Option<String> {
    if !ceiling_khz.is_finite() || ceiling_khz <= 0.0 {
        return None;
    }
    if crate::variant::is_lossless(track) && ceiling_khz < 16.5 {
        Some(format!(
            "频谱高频截止约 {ceiling_khz:.1} kHz；无损/高码率文件出现较早截止，可能为有损转码或低通，仅供参考"
        ))
    } else {
        Some(format!("频谱高频能量上限约 {ceiling_khz:.1} kHz"))
    }
}

pub(crate) fn parse_quality_preference(value: &str) -> Option<QualityPreference> {
    QualityPreference::from_key(value.trim())
}

pub(crate) fn has_cover(track: &Track) -> bool {
    track
        .cover_path
        .as_deref()
        .is_some_and(|path| !path.trim().is_empty())
}

pub(crate) fn metadata_score(track: &Track) -> u32 {
    let mut score = 0;
    if !track.title.trim().is_empty() {
        score += 3;
    }
    if !track.artist.trim().is_empty() {
        score += 2;
    }
    if !track.album.trim().is_empty() {
        score += 2;
    }
    if track
        .album_artist
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        score += 1;
    }
    if track.track_no.is_some() {
        score += 1;
    }
    if track.disc_no.is_some() {
        score += 1;
    }
    if track.year.is_some() {
        score += 1;
    }
    if track
        .genre
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        score += 1;
    }
    if has_cover(track) {
        score += 2;
    }
    score
}

fn ascii_has_word(haystack: &str, needle: &str) -> bool {
    let mut start = 0usize;
    while let Some(position) = haystack[start..].find(needle) {
        let absolute = start + position;
        let before_ok = absolute == 0 || !haystack.as_bytes()[absolute - 1].is_ascii_alphanumeric();
        let after_index = absolute + needle.len();
        let after_ok = after_index >= haystack.len()
            || !haystack.as_bytes()[after_index].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = absolute + needle.len();
    }
    false
}

/// Canonical version markers found in a title. Any difference between two
/// files blocks an automatic duplicate suggestion.
pub(crate) fn version_tokens(title: &str) -> BTreeSet<&'static str> {
    const LATIN: &[(&str, &str)] = &[
        ("live", "live"),
        ("remix", "remix"),
        ("remixed", "remix"),
        ("acoustic", "acoustic"),
        ("unplugged", "unplugged"),
        ("instrumental", "instrumental"),
        ("karaoke", "karaoke"),
        ("acapella", "acapella"),
        ("a cappella", "acapella"),
        ("demo", "demo"),
        ("extended", "extended"),
        ("remaster", "remaster"),
        ("remastered", "remaster"),
        ("mono", "mono"),
        ("stereo", "stereo"),
        ("cover", "cover"),
        ("off vocal", "instrumental"),
    ];
    const CJK: &[(&str, &str)] = &[
        ("伴奏", "instrumental"),
        ("纯音乐", "instrumental"),
        ("清唱", "acapella"),
        ("阿卡贝拉", "acapella"),
        ("卡拉OK", "karaoke"),
        ("卡拉ok", "karaoke"),
        ("现场", "live"),
        ("演唱会", "live"),
        ("翻唱", "cover"),
        ("人声伴唱", "vocal"),
    ];
    let lower = title.to_ascii_lowercase();
    let mut tokens = BTreeSet::new();
    for (needle, label) in LATIN {
        if ascii_has_word(&lower, needle) {
            tokens.insert(*label);
        }
    }
    for (needle, label) in CJK {
        if lower.contains(needle) {
            tokens.insert(*label);
        }
    }
    tokens
}

/// Hard metadata conflicts between two candidate files. `same_album` enables
/// track/disc number comparison because those differ legitimately between
/// albums/compilations.
pub(crate) fn metadata_conflicts(
    first: &SlimTrack,
    second: &SlimTrack,
    same_album: bool,
) -> Vec<SlimNote> {
    let mut conflicts = Vec::new();
    let first_tokens = version_tokens(&first.track.title);
    let second_tokens = version_tokens(&second.track.title);
    if first_tokens != second_tokens {
        let only_first: Vec<&str> = first_tokens.difference(&second_tokens).copied().collect();
        let only_second: Vec<&str> = second_tokens.difference(&first_tokens).copied().collect();
        conflicts.push(SlimNote::new(
            "version_mismatch",
            format!(
                "标题版本标记不一致：仅前者 [{}]，仅后者 [{}]",
                only_first.join(", "),
                only_second.join(", ")
            ),
        ));
    }

    let first_class = known_vocal(first.vocal_class);
    let second_class = known_vocal(second.vocal_class);
    if let (Some(a), Some(b)) = (first_class, second_class)
        && a != b
    {
        conflicts.push(SlimNote::new(
            "vocal_class_mismatch",
            format!(
                "人声分类不一致：{} ({}) vs {} ({})",
                a.as_str(),
                vocal_source_label(first.vocal_source),
                b.as_str(),
                vocal_source_label(second.vocal_source)
            ),
        ));
    }

    if same_album {
        if let (Some(a), Some(b)) = (first.track.track_no, second.track.track_no)
            && a != b
        {
            conflicts.push(SlimNote::new(
                "track_number_mismatch",
                format!("音轨号不一致：{a} vs {b}"),
            ));
        }
        if let (Some(a), Some(b)) = (first.track.disc_no, second.track.disc_no)
            && a != b
        {
            conflicts.push(SlimNote::new(
                "disc_number_mismatch",
                format!("碟号不一致：{a} vs {b}"),
            ));
        }
    }
    conflicts
}

fn known_vocal(class: Option<VocalClass>) -> Option<VocalClass> {
    class.filter(|class| *class != VocalClass::Unknown)
}

fn vocal_source_label(source: Option<VocalSource>) -> &'static str {
    match source {
        Some(VocalSource::Manual) => "manual",
        Some(VocalSource::Model) => "model",
        None => "none",
    }
}

pub(crate) fn duration_tolerance_ms(first: &Track, second: &Track) -> u64 {
    let shorter = first.duration_ms.min(second.duration_ms);
    (shorter / 200).max(1_500)
}

pub(crate) fn duration_matches(first: &Track, second: &Track) -> bool {
    if first.duration_ms == 0 || second.duration_ms == 0 {
        return false;
    }
    first.duration_ms.abs_diff(second.duration_ms) <= duration_tolerance_ms(first, second)
}

/// Keeper order for exact-byte / identical-PCM groups: richer metadata and
/// cover first, then the smaller file (same decoded audio), then path.
pub(crate) fn identical_order(first: &SlimTrack, second: &SlimTrack) -> Ordering {
    second
        .metadata_score
        .cmp(&first.metadata_score)
        .then_with(|| first.actual_size.cmp(&second.actual_size))
        .then_with(|| first.track.path.cmp(&second.track.path))
}

/// Keeper order for quality variants: the selected quality preference first,
/// then metadata completeness, then path. Smaller means better (sort target).
pub(crate) fn variant_order(
    first: &SlimTrack,
    second: &SlimTrack,
    preference: QualityPreference,
) -> Ordering {
    match compare_quality(&first.track, &second.track, preference) {
        Ordering::Greater => Ordering::Less,
        Ordering::Less => Ordering::Greater,
        Ordering::Equal => second
            .metadata_score
            .cmp(&first.metadata_score)
            .then_with(|| first.track.path.cmp(&second.track.path)),
    }
}

/// Same normalized album check used for track/disc conflict scope.
pub(crate) fn same_album(first: &Track, second: &Track) -> bool {
    normalize_text(&first.album) == normalize_text(&second.album)
}

pub(crate) fn normalize_text(value: &str) -> String {
    crate::variant::SongKey::from_fields(value, "", "").title
}
