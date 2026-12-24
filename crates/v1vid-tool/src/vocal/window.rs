//! Fixed-window sampling for 16 kHz mono PCM.

use crate::vocal::error::VocalError;

pub const SAMPLE_RATE: usize = 16_000;

pub fn rms_dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -240.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|&sample| {
            let value = sample as f64;
            value * value
        })
        .sum();
    let rms = (sum / samples.len() as f64).sqrt();
    20.0 * (rms.max(1e-12)).log10() as f32
}

/// Window start positions in milliseconds for windowed decoding.
///
/// Mirrors [`sample_windows`] without needing PCM: the core decoder can seek
/// directly to each start and read only one window.
pub fn window_starts_ms(
    duration_ms: u64,
    window_seconds: f32,
    min_windows: usize,
    max_windows: usize,
) -> Result<Vec<u64>, VocalError> {
    if !window_seconds.is_finite() || window_seconds <= 0.0 {
        return Err(VocalError::InvalidInput(
            "window_seconds must be positive".into(),
        ));
    }
    if min_windows == 0 || max_windows < min_windows {
        return Err(VocalError::InvalidInput("window bounds are invalid".into()));
    }
    let duration_ms = duration_ms.max(1);
    let window_ms = ((window_seconds as f64) * 1000.0).round().max(1.0) as u64;
    if duration_ms <= window_ms {
        return Ok(vec![0]);
    }
    let available = (duration_ms / window_ms).max(1);
    let target = ((duration_ms as f64 / (window_ms as f64 * 4.0)).ceil() as usize)
        .clamp(min_windows, max_windows)
        .min(available as usize)
        .max(1);
    if target == 1 {
        return Ok(vec![0]);
    }
    let last_start = duration_ms - window_ms;
    let mut starts: Vec<u64> = (0..target)
        .map(|index| ((index as f64 * last_start as f64) / (target - 1) as f64).round() as u64)
        .collect();
    starts.sort_unstable();
    starts.dedup();
    Ok(starts)
}

/// Pick evenly spaced windows and drop silent ones.
///
/// Mirrors the Python probe: `ceil(duration / (window_seconds * 4))` windows
/// clamped to `min_windows..=max_windows` and to the number of non-overlapping
/// windows available. Windows below `silence_dbfs` are skipped.
pub fn sample_windows(
    samples: &[f32],
    window_seconds: f32,
    min_windows: usize,
    max_windows: usize,
    silence_dbfs: f32,
) -> Result<Vec<&[f32]>, VocalError> {
    if !window_seconds.is_finite() || window_seconds <= 0.0 {
        return Err(VocalError::InvalidInput(
            "window_seconds must be positive".into(),
        ));
    }
    if min_windows == 0 || max_windows < min_windows {
        return Err(VocalError::InvalidInput("window bounds are invalid".into()));
    }
    if samples.is_empty() {
        return Ok(Vec::new());
    }

    let window_len = ((window_seconds as f64) * SAMPLE_RATE as f64)
        .round()
        .max(1.0) as usize;
    let duration_seconds = samples.len() as f64 / SAMPLE_RATE as f64;

    let mut starts: Vec<usize> = Vec::new();
    if samples.len() <= window_len {
        starts.push(0);
    } else {
        let available = (samples.len() / window_len).max(1);
        let target = ((duration_seconds / (window_seconds as f64 * 4.0)).ceil() as usize)
            .clamp(min_windows, max_windows)
            .min(available)
            .max(1);
        if target == 1 {
            starts.push(0);
        } else {
            let last_start = samples.len() - window_len;
            for index in 0..target {
                let start =
                    ((index as f64 * last_start as f64) / (target - 1) as f64).round() as usize;
                starts.push(start);
            }
            starts.sort_unstable();
            starts.dedup();
        }
    }

    let mut windows = Vec::with_capacity(starts.len());
    for start in starts {
        let end = (start + window_len).min(samples.len());
        let window = &samples[start..end];
        if rms_dbfs(window) <= silence_dbfs {
            continue;
        }
        windows.push(window);
    }
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_dbfs_handles_silence_and_signal() {
        assert_eq!(rms_dbfs(&[0.0; 100]), -240.0);
        let tone = [0.1_f32; 1000];
        assert!((rms_dbfs(&tone) + 20.0).abs() < 1e-4);
    }

    #[test]
    fn sample_windows_for_long_track_is_bounded() {
        let sample_rate = 16_000;
        let samples = vec![0.1_f32; 60 * sample_rate];
        let windows = sample_windows(&samples, 1.0, 4, 6, -50.0).unwrap();
        assert_eq!(windows.len(), 6);
        assert!(windows.iter().all(|window| window.len() == sample_rate));
    }

    #[test]
    fn silent_windows_are_dropped() {
        let sample_rate = 16_000;
        let mut samples = vec![0.0_f32; 10 * sample_rate];
        samples[..5 * sample_rate].fill(0.1);
        let windows = sample_windows(&samples, 1.0, 1, 4, -50.0).unwrap();
        assert_eq!(windows.len(), 2);
        assert!(windows.iter().all(|window| rms_dbfs(window) > -50.0));
    }

    #[test]
    fn empty_input_returns_no_windows() {
        assert!(sample_windows(&[], 3.0, 8, 24, -50.0).unwrap().is_empty());
    }

    #[test]
    fn invalid_window_config_is_rejected() {
        assert!(sample_windows(&[0.1; 10], 0.0, 8, 24, -50.0).is_err());
        assert!(sample_windows(&[0.1; 10], 3.0, 0, 24, -50.0).is_err());
        assert!(sample_windows(&[0.1; 10], 3.0, 8, 4, -50.0).is_err());
    }
}
