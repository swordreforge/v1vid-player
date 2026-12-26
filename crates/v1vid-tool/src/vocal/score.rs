//! Window-score aggregation, three-state prediction and MusicNN tag mapping.

use serde::{Deserialize, Serialize};

use crate::vocal::error::VocalError;

/// Result of one track after aggregation.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    rkyv::Archive,
    rkyv::Serialize,
    rkyv::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum VocalClass {
    Unknown,
    Vocal,
    Instrumental,
}

impl VocalClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Vocal => "vocal",
            Self::Instrumental => "instrumental",
        }
    }

    /// Parses the wire/CLI spellings (lowercase English or Chinese).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "unknown" | "未判定" | "不确定" => Some(Self::Unknown),
            "vocal" | "人声" => Some(Self::Vocal),
            "instrumental" | "纯音乐" | "器乐" => Some(Self::Instrumental),
            _ => None,
        }
    }
}

/// How per-window scores are collapsed into a track score.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Aggregate {
    /// Mean of the highest quarter of windows.
    #[default]
    Top25,
    Mean,
    P90,
    Max,
    Median,
}

impl Aggregate {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "top25" => Some(Self::Top25),
            "mean" => Some(Self::Mean),
            "p90" => Some(Self::P90),
            "max" => Some(Self::Max),
            "median" => Some(Self::Median),
            _ => None,
        }
    }
}

/// MusicNN MTT tag ids used as positive/negative evidence.
const MTT_POSITIVE_IDS: [usize; 10] = [13, 19, 20, 27, 35, 36, 39, 40, 48, 49];
const MTT_NEGATIVE_IDS: [usize; 3] = [21, 28, 44];
const MTT_LABEL_COUNT: usize = 50;

pub fn validate_thresholds(low: f32, high: f32) -> Result<(), VocalError> {
    if low.is_finite()
        && high.is_finite()
        && (0.0..=1.0).contains(&low)
        && (0.0..=1.0).contains(&high)
        && low < high
    {
        Ok(())
    } else {
        Err(VocalError::InvalidInput(format!(
            "thresholds must satisfy 0 <= low < high <= 1, got low={low}, high={high}"
        )))
    }
}

fn percentile(values: &[f32], fraction: f32) -> f32 {
    let mut ordered = values.to_vec();
    ordered.sort_by(f32::total_cmp);
    if ordered.len() == 1 {
        return ordered[0];
    }
    let position = (ordered.len() - 1) as f32 * fraction;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    if lower == upper {
        return ordered[lower];
    }
    let weight = position - lower as f32;
    ordered[lower] * (1.0 - weight) + ordered[upper] * weight
}

pub fn aggregate_scores(scores: impl IntoIterator<Item = f32>, method: Aggregate) -> f32 {
    let values: Vec<f32> = scores
        .into_iter()
        .filter(|score| score.is_finite())
        .collect();
    if values.is_empty() {
        return 0.0;
    }
    match method {
        Aggregate::Mean => values.iter().sum::<f32>() / values.len() as f32,
        Aggregate::Max => values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        Aggregate::Median => percentile(&values, 0.5),
        Aggregate::P90 => percentile(&values, 0.9),
        Aggregate::Top25 => {
            let mut ordered = values;
            ordered.sort_by(|left, right| right.total_cmp(left));
            let count = ordered.len().div_ceil(4);
            ordered[..count].iter().sum::<f32>() / count as f32
        }
    }
}

pub fn predict_score(
    score: f32,
    low: f32,
    high: f32,
    has_windows: bool,
) -> Result<VocalClass, VocalError> {
    validate_thresholds(low, high)?;
    if !has_windows || !score.is_finite() {
        return Ok(VocalClass::Unknown);
    }
    if score >= high {
        Ok(VocalClass::Vocal)
    } else if score <= low {
        Ok(VocalClass::Instrumental)
    } else {
        Ok(VocalClass::Unknown)
    }
}

pub fn vocal_fraction(scores: impl IntoIterator<Item = f32>, threshold: f32) -> f32 {
    let values: Vec<f32> = scores
        .into_iter()
        .filter(|score| score.is_finite())
        .collect();
    if values.is_empty() {
        return 0.0;
    }
    let above = values.iter().filter(|&&score| score >= threshold).count();
    above as f32 / values.len() as f32
}

/// Non-audio metadata hint from title/album/file/directory names. It only
/// shifts the model score modestly; explicit instrumental conventions
/// (`(Instrumental)`, `(伴奏)`, ...) can rescue borderline-singing tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentHint {
    Instrumental,
    Vocal,
}

const INSTRUMENTAL_HINT_PENALTY: f32 = 0.20;
const VOCAL_HINT_BONUS: f32 = 0.06;

fn normalized_text(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for ch in text.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || !ch.is_ascii() {
            normalized.push(ch);
        } else {
            normalized.push(' ');
        }
    }
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Look for explicit content markers in names usually written by library
/// conventions: `(Instrumental)`, `off vocal`, `伴奏`, `卡拉OK`, `(Vocal)`,
/// `清唱`, etc. Plain unrelated words and `Vocaloid` are ignored.
pub fn text_hint(text: &str) -> Option<ContentHint> {
    let normalized = normalized_text(text);
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    let has_phrase = |phrase: &str| {
        let words: Vec<&str> = phrase.split_whitespace().collect();
        !words.is_empty()
            && tokens
                .windows(words.len())
                .any(|window| window == words.as_slice())
    };
    let has_token = |token: &str| tokens.contains(&token);

    let instrumental = has_token("instrumental")
        || has_token("inst")
        || has_token("offvocal")
        || has_phrase("off vocal")
        || has_token("karaoke")
        || text.contains("伴奏")
        || text.contains("纯音乐")
        || text.contains("无人声")
        || text.contains("无词")
        || text.to_lowercase().contains("卡拉ok");
    if instrumental {
        return Some(ContentHint::Instrumental);
    }

    let vocal = has_token("vocal")
        || has_token("vocals")
        || has_token("acapella")
        || has_phrase("a cappella")
        || text.contains("清唱")
        || text.contains("阿卡贝拉")
        || text.contains("人声版");
    vocal.then_some(ContentHint::Vocal)
}

pub fn adjust_score_with_hint(score: f32, hint: Option<ContentHint>) -> f32 {
    if !score.is_finite() {
        return score;
    }
    match hint {
        Some(ContentHint::Instrumental) => (score - INSTRUMENTAL_HINT_PENALTY).clamp(0.0, 1.0),
        Some(ContentHint::Vocal) => (score + VOCAL_HINT_BONUS).clamp(0.0, 1.0),
        None => score,
    }
}

/// Map MusicNN's 50 multi-label tag probabilities to a 0..1 vocal score.
///
/// `0.5 + max(positive tags) - max(negative tags)`, clamped to 0..1.
pub fn tag_score(probabilities: &[f32]) -> Result<f32, VocalError> {
    if probabilities.len() < MTT_LABEL_COUNT {
        return Err(VocalError::InvalidModel(format!(
            "MusicNN output has {} tags, expected at least {MTT_LABEL_COUNT}",
            probabilities.len()
        )));
    }
    let positive = MTT_POSITIVE_IDS
        .iter()
        .map(|&index| probabilities[index])
        .fold(f32::NEG_INFINITY, f32::max);
    let negative = MTT_NEGATIVE_IDS
        .iter()
        .map(|&index| probabilities[index])
        .fold(f32::NEG_INFINITY, f32::max);
    Ok((0.5 + positive - negative).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top25_uses_the_highest_quarter() {
        let scores = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
        assert!((aggregate_scores(scores, Aggregate::Top25) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn other_aggregates_match_the_probe() {
        let scores = [0.0, 0.5, 1.0];
        assert!((aggregate_scores(scores, Aggregate::Mean) - 0.5).abs() < 1e-6);
        assert!((aggregate_scores(scores, Aggregate::Median) - 0.5).abs() < 1e-6);
        assert!((aggregate_scores(scores, Aggregate::Max) - 1.0).abs() < 1e-6);
        assert!((aggregate_scores(scores, Aggregate::P90) - 0.9).abs() < 1e-6);
        assert_eq!(aggregate_scores([], Aggregate::Top25), 0.0);
        assert_eq!(Aggregate::parse("top25"), Some(Aggregate::Top25));
        assert_eq!(Aggregate::parse("bogus"), None);
    }

    #[test]
    fn thresholds_keep_an_unknown_band() {
        assert_eq!(
            predict_score(0.65, 0.35, 0.65, true).unwrap(),
            VocalClass::Vocal
        );
        assert_eq!(
            predict_score(0.35, 0.35, 0.65, true).unwrap(),
            VocalClass::Instrumental
        );
        assert_eq!(
            predict_score(0.50, 0.35, 0.65, true).unwrap(),
            VocalClass::Unknown
        );
        assert_eq!(
            predict_score(0.99, 0.35, 0.65, false).unwrap(),
            VocalClass::Unknown
        );
        assert_eq!(VocalClass::Vocal.as_str(), "vocal");
    }

    #[test]
    fn invalid_thresholds_are_rejected() {
        assert!(validate_thresholds(0.6, 0.6).is_err());
        assert!(validate_thresholds(-0.1, 0.5).is_err());
        assert!(validate_thresholds(0.1, 1.1).is_err());
    }

    #[test]
    fn vocal_fraction_counts_scores_at_or_above_the_threshold() {
        assert!((vocal_fraction([0.2, 0.7, 0.65, 0.1], 0.65) - 0.5).abs() < 1e-6);
        assert_eq!(vocal_fraction([], 0.65), 0.0);
    }

    #[test]
    fn tag_score_uses_positive_minus_negative_tags() {
        let mut probabilities = vec![0.0_f32; MTT_LABEL_COUNT];
        probabilities[13] = 0.18; // vocal
        probabilities[21] = 0.03; // no vocals
        assert!((tag_score(&probabilities).unwrap() - 0.65).abs() < 1e-6);

        probabilities.fill(0.0);
        probabilities[35] = 0.25; // choir
        probabilities[44] = 0.05; // no voice
        assert!((tag_score(&probabilities).unwrap() - 0.70).abs() < 1e-6);
        assert!(tag_score(&[0.0; 10]).is_err());
    }

    #[test]
    fn filename_conventions_produce_modest_hints() {
        assert_eq!(
            text_hint("Key Ingredient (Instrumental)"),
            Some(ContentHint::Instrumental)
        );
        assert_eq!(
            text_hint("world.execute(me);_Instrumental_96-24"),
            Some(ContentHint::Instrumental)
        );
        assert_eq!(text_hint("Song (伴奏)"), Some(ContentHint::Instrumental));
        assert_eq!(
            text_hint("Song [Off Vocal]"),
            Some(ContentHint::Instrumental)
        );
        assert_eq!(text_hint("Song (卡拉OK)"), Some(ContentHint::Instrumental));
        assert_eq!(text_hint("Song (A Cappella)"), Some(ContentHint::Vocal));
        assert_eq!(text_hint("Song 清唱版"), Some(ContentHint::Vocal));
        assert_eq!(text_hint("Vocaloid Collection"), None);
        assert_eq!(text_hint("Instrumental"), Some(ContentHint::Instrumental));
        assert_eq!(text_hint("Live at Budokan"), None);
    }

    #[test]
    fn hints_shift_scores_instead_of_blindly_overriding_model() {
        use crate::vocal::{VocalConfig, classify_scores_with_hint};

        let config = VocalConfig::default();
        let unknown = classify_scores_with_hint(&[0.56], &config, None).unwrap();
        assert_eq!(unknown.class, VocalClass::Unknown);
        let hinted_inst =
            classify_scores_with_hint(&[0.56], &config, Some(ContentHint::Instrumental)).unwrap();
        assert_eq!(hinted_inst.class, VocalClass::Instrumental);
        assert!((hinted_inst.score - 0.36).abs() < 1e-6);

        let hinted_vocal =
            classify_scores_with_hint(&[0.56], &config, Some(ContentHint::Vocal)).unwrap();
        assert_eq!(hinted_vocal.class, VocalClass::Vocal);

        // A strongly vocal track is not flipped by an instrumental hint.
        let strong =
            classify_scores_with_hint(&[0.95], &config, Some(ContentHint::Instrumental)).unwrap();
        assert_eq!(strong.class, VocalClass::Vocal);
    }
}
