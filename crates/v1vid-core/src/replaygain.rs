use crate::model::{ReplayGainMode, Track};

pub const R128_TARGET_LUFS: f32 = -18.0;

pub fn gain_for_track(track: &Track, mode: ReplayGainMode, target_lufs: f32) -> f32 {
    let (gain_db, peak) = match mode {
        ReplayGainMode::Off => return 1.0,
        ReplayGainMode::Track => resolve(
            track.replaygain_track_gain,
            track.lufs,
            track.replaygain_track_peak,
            track.lufs_peak,
            target_lufs,
        ),
        ReplayGainMode::Album => {
            if track.replaygain_album_gain.is_some() || track.album_lufs.is_some() {
                resolve(
                    track.replaygain_album_gain,
                    track.album_lufs,
                    track.replaygain_album_peak.or(track.replaygain_track_peak),
                    track.album_lufs_peak,
                    target_lufs,
                )
            } else {
                resolve(
                    track.replaygain_track_gain,
                    track.lufs,
                    track.replaygain_track_peak,
                    track.lufs_peak,
                    target_lufs,
                )
            }
        }
    };

    let Some((gain_db, peak)) = gain_db.map(|gain| (gain, peak)) else {
        return 1.0;
    };

    let linear = 10f32.powf(gain_db / 20.0);
    let linear = match peak {
        Some(peak) if peak > 0.0 => linear.min(1.0 / peak),
        _ => linear,
    };

    linear.clamp(0.0, 4.0)
}

fn resolve(
    tag_gain: Option<f32>,
    lufs: Option<f32>,
    tag_peak: Option<f32>,
    lufs_peak: Option<f32>,
    target_lufs: f32,
) -> (Option<f32>, Option<f32>) {
    let gain = tag_gain.or_else(|| lufs.map(|lufs| target_lufs - lufs));
    (gain, tag_peak.or(lufs_peak))
}

pub fn parse_gain_db(text: &str) -> Option<f32> {
    text.split_whitespace()
        .next()?
        .trim_end_matches("dB")
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
}

pub fn parse_peak(text: &str) -> Option<f32> {
    text.split_whitespace()
        .next()?
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite() && *value >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> Track {
        Track {
            replaygain_track_gain: Some(-6.0),
            replaygain_track_peak: Some(0.5),
            replaygain_album_gain: Some(-9.0),
            replaygain_album_peak: Some(0.25),
            ..Default::default()
        }
    }

    #[test]
    fn parses_replaygain_values() {
        assert_eq!(parse_gain_db("-7.25 dB"), Some(-7.25));
        assert_eq!(parse_gain_db("+1.5"), Some(1.5));
        assert_eq!(parse_peak("0.987"), Some(0.987));
        assert_eq!(parse_peak("-1"), None);
    }

    #[test]
    fn track_and_album_modes_use_their_values() {
        let track = track();
        assert_eq!(gain_for_track(&track, ReplayGainMode::Off, -18.0), 1.0);
        assert!((gain_for_track(&track, ReplayGainMode::Track, -18.0) - 0.501_187).abs() < 1e-5);
        assert!((gain_for_track(&track, ReplayGainMode::Album, -18.0) - 0.354_813).abs() < 1e-5);
    }

    #[test]
    fn missing_tag_bypasses_gain() {
        let track = Track::default();
        assert_eq!(gain_for_track(&track, ReplayGainMode::Track, -18.0), 1.0);
    }

    #[test]
    fn falls_back_to_scanned_loudness() {
        let track = Track {
            lufs: Some(-12.0),
            lufs_peak: Some(0.5),
            ..Default::default()
        };
        assert!((gain_for_track(&track, ReplayGainMode::Track, -18.0) - 0.501_187).abs() < 1e-5);
        assert!((gain_for_track(&track, ReplayGainMode::Track, -23.0) - 0.281_838).abs() < 1e-5);
    }

    #[test]
    fn album_loudness_takes_priority_over_track_gain() {
        let track = Track {
            replaygain_track_gain: Some(-6.0),
            album_lufs: Some(-12.0),
            album_lufs_peak: Some(0.5),
            ..Default::default()
        };
        assert!((gain_for_track(&track, ReplayGainMode::Album, -18.0) - 0.501_187).abs() < 1e-5);
    }

    #[test]
    fn peak_limits_positive_gain() {
        let track = Track {
            replaygain_track_gain: Some(12.0),
            replaygain_track_peak: Some(0.8),
            ..Default::default()
        };
        assert!((gain_for_track(&track, ReplayGainMode::Track, -18.0) - 1.25).abs() < 1e-6);
    }
}
