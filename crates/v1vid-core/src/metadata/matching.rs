//! Album candidate scoring and duration alignment, ported from `补齐.py`.

use crate::api::dto::MetadataSource;
use crate::metadata::normalize::{base_title, is_cjk, sim};
use crate::metadata::providers::{AlbumCandidate, CandidateTrack, OnlineClient};

#[derive(Debug, Clone)]
pub struct LocalAlignFile {
    pub index: usize,
    pub duration_s: f64,
    pub disc: u32,
    pub track: u32,
}

/// Ordered-ish duration score. Sorting both sides tolerates track order
/// differences while the DP lets the provider list contain extra tracks.
pub fn dur_score(files_dur: &[f64], track_dur: &[f64]) -> f64 {
    if files_dur.is_empty() || track_dur.is_empty() {
        return 0.0;
    }
    let mut a: Vec<f64> = files_dur.to_vec();
    let mut b: Vec<f64> = track_dur.to_vec();
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![f64::INFINITY; m + 1]; n + 1];
    dp[0].fill(0.0);
    for i in 1..=n {
        for j in 1..=m {
            let take = dp[i - 1][j - 1] + (a[i - 1] - b[j - 1]).abs();
            let skip = dp[i][j - 1];
            dp[i][j] = take.min(skip);
        }
    }
    let err = dp[n][m] / n as f64;
    if !err.is_finite() {
        return 0.0;
    }
    if err <= 1.0 {
        1.0
    } else if err <= 3.0 {
        1.0 - (err - 1.0) / 2.0 * 0.5
    } else if err <= 10.0 {
        (0.5 - (err - 3.0) / 7.0 * 0.5).max(0.0)
    } else {
        0.0
    }
}

/// Score one candidate. Weights match the prototype: album 0.40, duration
/// 0.30, track count 0.15, artist 0.15 (same-script only).
pub fn score_candidate(
    cand: &AlbumCandidate,
    artist: &str,
    album: &str,
    files_dur: &[f64],
    tracks: Option<&[CandidateTrack]>,
) -> f64 {
    let n_files = files_dur.len();
    let s_album = sim(&base_title(&cand.album), &base_title(album));
    let same_script =
        artist.is_empty() || cand.artist.is_empty() || is_cjk(artist) == is_cjk(&cand.artist);
    let (s_artist, w_artist) = if !artist.is_empty() && !cand.artist.is_empty() && same_script {
        (sim(&cand.artist, artist), 0.15)
    } else {
        (0.0, 0.0)
    };

    let single_long = n_files == 1 && files_dur.first().is_some_and(|dur| *dur > 600.0);
    let (s_dur, w_dur, s_cnt, w_cnt) = if let Some(tracks) = tracks {
        if single_long {
            let total: f64 = tracks.iter().map(|track| track.duration_s).sum();
            let ratio = if total > 0.0 {
                (files_dur[0] - total).abs() / total
            } else {
                9.0
            };
            let s_dur = if ratio < 0.08 {
                1.0
            } else if ratio < 0.15 {
                1.0 - (ratio - 0.08) / 0.07 * 0.5
            } else if ratio < 0.25 {
                (0.5 - (ratio - 0.15) / 0.10 * 0.4).max(0.0)
            } else {
                0.0
            };
            (s_dur, 0.45, 0.0, 0.0)
        } else {
            let track_durs: Vec<f64> = tracks.iter().map(|track| track.duration_s).collect();
            let s_dur = dur_score(files_dur, &track_durs);
            let expected = if cand.track_count == 0 {
                n_files
            } else {
                cand.track_count
            };
            let delta = expected.abs_diff(n_files);
            let s_cnt = if delta == 0 {
                1.0
            } else if delta <= 1 {
                0.5
            } else {
                0.0
            };
            (s_dur, 0.30, s_cnt, 0.15)
        }
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };

    let total_weight = 0.40 + w_artist + w_dur + w_cnt;
    let raw = 0.40 * s_album + w_artist * s_artist + w_dur * s_dur + w_cnt * s_cnt;
    let mut value = (raw / total_weight).min(1.0);
    if w_artist > 0.0 && s_artist < 0.35 {
        value *= 0.6;
    }
    (value * 1000.0).round() / 1000.0
}

pub(crate) fn parse_leading_u32(value: &str) -> u32 {
    value
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

/// Align local files to candidate tracks. Equal track counts use disc/track
/// order; otherwise an order-preserving duration DP aligns when a local file
/// or provider track is missing (a middle skip used to shift every later
/// match with the old greedy nearest-duration pairing).
pub fn align(files: &[LocalAlignFile], tracks: &[CandidateTrack]) -> Vec<(usize, usize)> {
    let mut ordered: Vec<&LocalAlignFile> = files.iter().collect();
    ordered.sort_by_key(|file| (file.disc.max(1), file.track));
    if ordered.len() == tracks.len() {
        return ordered
            .into_iter()
            .enumerate()
            .map(|(pos, file)| (file.index, pos))
            .collect();
    }
    const SKIP_COST: f64 = 6.0;
    let n = ordered.len();
    let m = tracks.len();
    let mut dp = vec![vec![f64::INFINITY; m + 1]; n + 1];
    let mut choice = vec![vec![0u8; m + 1]; n + 1]; // 1 match, 2 skip file, 3 skip track
    dp[0][0] = 0.0;
    for i in 1..=n {
        dp[i][0] = i as f64 * SKIP_COST;
        choice[i][0] = 2;
    }
    for j in 1..=m {
        dp[0][j] = j as f64 * SKIP_COST;
        choice[0][j] = 3;
    }
    for i in 1..=n {
        for j in 1..=m {
            let diff = (tracks[j - 1].duration_s - ordered[i - 1].duration_s).abs();
            let mut best = dp[i - 1][j] + SKIP_COST;
            let mut picked = 2u8;
            let skip_track = dp[i][j - 1] + SKIP_COST;
            if skip_track < best {
                best = skip_track;
                picked = 3;
            }
            if diff <= 6.0 {
                let matched = dp[i - 1][j - 1] + diff;
                if matched <= best {
                    best = matched;
                    picked = 1;
                }
            }
            dp[i][j] = best;
            choice[i][j] = picked;
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        match choice[i][j] {
            1 => {
                pairs.push((ordered[i - 1].index, j - 1));
                i -= 1;
                j -= 1;
            }
            2 => i -= 1,
            _ => j -= 1,
        }
    }
    pairs.reverse();
    pairs
}

/// Look through a Deezer artist's discography by duration fingerprint. Used
/// when artist/album names differ across scripts (for example CJK vs romanized).
pub fn discography_match(
    client: &OnlineClient,
    artist: &str,
    files_dur: &[f64],
) -> Result<Option<(AlbumCandidate, f64, Vec<CandidateTrack>)>, String> {
    let (_, albums) = client
        .artist_albums(artist)
        .map_err(|error| error.to_string())?;
    let mut hits: Vec<(f64, AlbumCandidate, Vec<CandidateTrack>)> = Vec::new();
    for album in albums.into_iter().take(120) {
        let mut candidate = album;
        let Ok(tracks) = client.album_tracks(&mut candidate) else {
            continue;
        };
        if tracks.len().abs_diff(files_dur.len()) > 1 {
            continue;
        }
        let durs: Vec<f64> = tracks.iter().map(|track| track.duration_s).collect();
        let ds = dur_score(files_dur, &durs);
        if ds >= 0.75 {
            hits.push((ds, candidate, tracks));
        }
    }
    hits.sort_by(|left, right| right.0.total_cmp(&left.0));
    if hits.len() > 1 && (hits[0].0 - hits[1].0).abs() < 0.02 {
        return Ok(None);
    }
    Ok(hits.into_iter().next().map(|(ds, candidate, tracks)| {
        let score = ((0.5 + 0.5 * ds) * 1000.0).round() / 1000.0;
        (candidate, score, tracks)
    }))
}

/// Total duration score used by the prototype's single-long-track rule and
/// by tests.
pub fn candidate_album_sources_match(candidate: &AlbumCandidate) -> bool {
    matches!(
        candidate.source,
        MetadataSource::Deezer | MetadataSource::Itunes | MetadataSource::Qq
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(duration: f64, number: u32) -> CandidateTrack {
        CandidateTrack {
            title: format!("Track {number}"),
            artist: "Artist".into(),
            duration_s: duration,
            track: number,
            disc: 1,
        }
    }

    fn candidate() -> AlbumCandidate {
        AlbumCandidate {
            source: MetadataSource::Deezer,
            id: "1".into(),
            album: "Album".into(),
            artist: "Artist".into(),
            track_count: 3,
            cover: None,
            date: String::new(),
        }
    }

    #[test]
    fn duration_score_handles_missing_and_out_of_order_tracks() {
        assert_eq!(
            dur_score(&[100.0, 200.0, 300.0], &[300.2, 99.8, 200.1]),
            1.0
        );
        let partial = dur_score(&[100.0, 200.0], &[100.0, 200.0, 300.0]);
        assert!(partial >= 0.99, "{partial}");
        assert_eq!(dur_score(&[], &[1.0]), 0.0);
        assert!(dur_score(&[100.0], &[150.0]) < 0.5);
    }

    #[test]
    fn scoring_uses_album_artist_duration_and_track_count() {
        let cand = candidate();
        let tracks = vec![track(200.0, 1), track(210.0, 2), track(220.0, 3)];
        let good = score_candidate(
            &cand,
            "Artist",
            "Album",
            &[200.0, 210.0, 220.0],
            Some(&tracks),
        );
        assert!(good >= 0.95, "{good}");
        let wrong_artist = score_candidate(
            &cand,
            "Different Artist",
            "Album",
            &[200.0, 210.0, 220.0],
            Some(&tracks),
        );
        assert!(wrong_artist < good);
    }

    #[test]
    fn align_equal_count_orders_by_disc_and_track_and_greedy_falls_back() {
        let files = vec![
            LocalAlignFile {
                index: 0,
                duration_s: 100.0,
                disc: 1,
                track: 1,
            },
            LocalAlignFile {
                index: 1,
                duration_s: 200.0,
                disc: 1,
                track: 2,
            },
        ];
        let tracks = vec![track(200.0, 1), track(100.0, 2)];
        assert_eq!(align(&files, &tracks), vec![(0, 0), (1, 1)]);

        let tracks_extra = vec![track(100.0, 1), track(200.0, 2), track(500.0, 3)];
        let pairs = align(&files, &tracks_extra);
        assert_eq!(pairs.len(), 2);
        assert!(pairs.iter().all(|(_, track_index)| *track_index < 2));
    }

    #[test]
    fn align_skips_a_missing_middle_track_without_shifting_later_matches() {
        let files = vec![
            LocalAlignFile {
                index: 0,
                duration_s: 100.0,
                disc: 1,
                track: 1,
            },
            LocalAlignFile {
                index: 1,
                duration_s: 100.5,
                disc: 1,
                track: 2,
            },
            LocalAlignFile {
                index: 2,
                duration_s: 300.0,
                disc: 1,
                track: 4,
            },
        ];
        let tracks = vec![
            track(100.0, 1),
            track(100.4, 2),
            track(250.0, 3),
            track(300.0, 4),
        ];
        assert_eq!(align(&files, &tracks), vec![(0, 0), (1, 1), (2, 3)]);
    }

    #[test]
    fn parse_leading_number_is_lenient() {
        assert_eq!(parse_leading_u32("03/12"), 3);
        assert_eq!(parse_leading_u32(" 2 "), 2);
        assert_eq!(parse_leading_u32(""), 0);
    }
}
