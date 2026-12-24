//! Vocal / instrumental logic layer.
//!
//! The module operates on 16 kHz mono PCM only. It does not decode files,
//! touch SQLite or perform IPC; callers in `v1vid-core` own those layers.

mod error;
mod mel;
mod musicnn;
mod score;
mod simd;
mod window;

pub use error::VocalError;
pub use musicnn::MusicnnMtt;
pub use score::{
    Aggregate, ContentHint, VocalClass, aggregate_scores, predict_score, tag_score, text_hint,
    validate_thresholds, vocal_fraction,
};
pub use window::{SAMPLE_RATE, rms_dbfs, sample_windows, window_starts_ms};

/// Candidate production threshold (see `docs/vocal-classification-plan.md`).
pub const DEFAULT_LOW: f32 = 0.52;
pub const DEFAULT_HIGH: f32 = 0.60;

#[derive(Debug, Clone, PartialEq)]
pub struct VocalConfig {
    /// At or below this score the track is instrumental.
    pub low: f32,
    /// At or above this score the track is vocal.
    pub high: f32,
    pub window_seconds: f32,
    pub min_windows: usize,
    pub max_windows: usize,
    pub silence_dbfs: f32,
    pub aggregate: Aggregate,
}

impl Default for VocalConfig {
    fn default() -> Self {
        Self {
            low: DEFAULT_LOW,
            high: DEFAULT_HIGH,
            window_seconds: 3.0,
            min_windows: 8,
            max_windows: 24,
            silence_dbfs: -50.0,
            aggregate: Aggregate::Top25,
        }
    }
}

impl VocalConfig {
    pub fn validate(&self) -> Result<(), VocalError> {
        validate_thresholds(self.low, self.high)?;
        if !self.window_seconds.is_finite() || self.window_seconds <= 0.0 {
            return Err(VocalError::InvalidInput(
                "window_seconds must be positive".into(),
            ));
        }
        if self.min_windows == 0 || self.max_windows < self.min_windows {
            return Err(VocalError::InvalidInput("window bounds are invalid".into()));
        }
        if !self.silence_dbfs.is_finite() {
            return Err(VocalError::InvalidInput(
                "silence_dbfs must be finite".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackVocalResult {
    pub score: f32,
    pub class: VocalClass,
    pub window_scores: Vec<f32>,
    pub vocal_fraction: f32,
}

/// Collapse already computed window scores into a track result.
pub fn classify_scores(
    window_scores: &[f32],
    config: &VocalConfig,
) -> Result<TrackVocalResult, VocalError> {
    classify_scores_with_hint(window_scores, config, None)
}

/// Like [`classify_scores`], combining the audio score with an explicit name
/// hint. Hints never replace the model outright: they only move the score.
pub fn classify_scores_with_hint(
    window_scores: &[f32],
    config: &VocalConfig,
    hint: Option<ContentHint>,
) -> Result<TrackVocalResult, VocalError> {
    config.validate()?;
    let raw_score = aggregate_scores(window_scores.iter().copied(), config.aggregate);
    let score = score::adjust_score_with_hint(raw_score, hint);
    let class = predict_score(score, config.low, config.high, !window_scores.is_empty())?;
    let vocal_fraction = vocal_fraction(window_scores.iter().copied(), config.high);
    Ok(TrackVocalResult {
        score,
        class,
        window_scores: window_scores.to_vec(),
        vocal_fraction,
    })
}

/// Sample windows from 16 kHz mono PCM and classify the track.
pub fn classify_pcm_16k(
    samples_16k: &[f32],
    model: &MusicnnMtt,
    config: &VocalConfig,
) -> Result<TrackVocalResult, VocalError> {
    config.validate()?;
    let windows = sample_windows(
        samples_16k,
        config.window_seconds,
        config.min_windows,
        config.max_windows,
        config.silence_dbfs,
    )?;
    if windows.is_empty() {
        return Ok(TrackVocalResult {
            score: 0.0,
            class: VocalClass::Unknown,
            window_scores: Vec::new(),
            vocal_fraction: 0.0,
        });
    }
    let scores = model.score_windows(&windows)?;
    classify_scores(&scores, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_matches_the_documented_candidate() {
        let config = VocalConfig::default();
        assert_eq!(config.low, 0.52);
        assert_eq!(config.high, 0.60);
        assert_eq!(config.window_seconds, 3.0);
        assert_eq!(config.aggregate, Aggregate::Top25);
        config.validate().unwrap();
    }

    #[test]
    fn classify_scores_applies_three_state_thresholds() {
        let config = VocalConfig::default();
        let vocal = classify_scores(&[0.8, 0.9, 0.7, 0.6], &config).unwrap();
        assert_eq!(vocal.class, VocalClass::Vocal);
        let instrumental = classify_scores(&[0.1, 0.2, 0.3, 0.4], &config).unwrap();
        assert_eq!(instrumental.class, VocalClass::Instrumental);
        let unknown = classify_scores(&[0.55, 0.56], &config).unwrap();
        assert_eq!(unknown.class, VocalClass::Unknown);
        let empty = classify_scores(&[], &config).unwrap();
        assert_eq!(empty.class, VocalClass::Unknown);
        assert_eq!(empty.score, 0.0);
    }

    #[test]
    fn invalid_config_is_rejected() {
        let equal_thresholds = VocalConfig {
            low: 0.60,
            high: 0.60,
            ..VocalConfig::default()
        };
        assert!(equal_thresholds.validate().is_err());
        let zero_window = VocalConfig {
            window_seconds: 0.0,
            ..VocalConfig::default()
        };
        assert!(zero_window.validate().is_err());
    }
}
