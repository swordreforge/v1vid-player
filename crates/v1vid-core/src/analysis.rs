use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::decode::Reader;
use crate::error::{Error, Result};
use crate::loudness::{EbuR128, LoudnessAnalysis, integrated_from_blocks};
use crate::model::Track;

/// Decodes a whole file and measures its EBU R128 loudness.
///
/// This sits in `analysis` rather than next to the decoder because it is what
/// the analysis job does with the decoded signal; the decoder stays a plain
/// "bytes to PCM" layer with no loudness knowledge.
pub fn analyze_loudness_blocks(path: &Path) -> Result<LoudnessAnalysis> {
    let mut reader = Reader::open(path)?;
    let mut analyzer = EbuR128::new();
    let mut mono = false;

    while let Some(decoded) = reader.next_audio()? {
        mono = decoded.mono;
        if mono {
            analyzer.add_mono_interleaved(&decoded.samples);
        } else {
            analyzer.add_interleaved(&decoded.samples);
        }
    }

    let tail = reader.finish_audio();
    if !tail.is_empty() {
        if mono {
            analyzer.add_mono_interleaved(&tail);
        } else {
            analyzer.add_interleaved(&tail);
        }
    }

    analyzer
        .finish_with_blocks()
        .ok_or_else(|| Error::Audio("track too short for EBU R128".into()))
}

/// Convenience form for callers that only need the numbers.
pub fn analyze_loudness(path: &Path) -> Result<(f32, f32)> {
    analyze_loudness_blocks(path).map(|analysis| (analysis.lufs, analysis.peak))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisStatus {
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub analyzed: usize,
    pub skipped: usize,
    pub errors: usize,
    pub current: Option<String>,
    pub last_error: Option<String>,
}

pub struct AnalysisJob {
    running: AtomicBool,
    status: Mutex<AnalysisStatus>,
}

impl AnalysisJob {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            status: Mutex::new(AnalysisStatus::default()),
        })
    }

    pub fn status(&self) -> AnalysisStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }

    pub fn start(self: &Arc<Self>, db: Arc<Db>, force: bool) -> bool {
        tracing::debug!("analysis start force={force}");
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            tracing::debug!("analysis start rejected: already running");
            return false;
        }

        if let Ok(mut status) = self.status.lock() {
            *status = AnalysisStatus {
                running: true,
                ..Default::default()
            };
        }

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-analyze".into())
            .spawn(move || {
                let result = run_analysis(&db, &job, force);
                if let Ok(mut status) = job.status.lock() {
                    if let Err(error) = result {
                        status.last_error = Some(error.to_string());
                    }
                    status.current = None;
                    status.running = false;
                }
                job.running.store(false, Ordering::Release);
            });

        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.last_error = Some(error.to_string());
            }
            return false;
        }

        true
    }

    fn set_total(&self, total: usize) {
        if let Ok(mut status) = self.status.lock() {
            status.total = total;
        }
    }

    fn set_current(&self, track: &Track) {
        if let Ok(mut status) = self.status.lock() {
            status.current = Some(if track.title.is_empty() {
                track.path.clone()
            } else {
                track.title.clone()
            });
        }
    }

    fn finish_track(&self, analyzed: bool, skipped: bool, error: Option<String>) {
        if let Ok(mut status) = self.status.lock() {
            status.done += 1;
            if analyzed {
                status.analyzed += 1;
            }
            if skipped {
                status.skipped += 1;
            }
            if let Some(error) = error {
                status.errors += 1;
                status.last_error = Some(error);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum GroupKey {
    Album(String, String),
    Single(i64),
}

fn run_analysis(db: &Db, job: &AnalysisJob, force: bool) -> Result<()> {
    let tracks: Vec<Track> = db
        .list_tracks()?
        .into_iter()
        .filter(|track| !track.is_reference())
        .collect();
    tracing::debug!("analysis loaded {} tracks force={force}", tracks.len());
    job.set_total(tracks.len());

    for group in group_tracks(tracks) {
        let skip = !force
            && group
                .iter()
                .all(|track| track.lufs.is_some() && track.album_lufs.is_some());

        tracing::debug!(
            "analysis group force={} size={} skip={} first_lufs={:?} first_album={:?}",
            force,
            group.len(),
            skip,
            group.first().and_then(|track| track.lufs),
            group.first().and_then(|track| track.album_lufs)
        );

        if skip {
            for track in &group {
                job.set_current(track);
                job.finish_track(false, true, None);
            }
            continue;
        }

        let mut blocks = Vec::new();
        let mut peak = 0.0f32;
        let mut ids = Vec::new();
        let mut measured: HashSet<&str> = HashSet::new();

        for track in &group {
            job.set_current(track);

            // Every CUE span of one media file measures the same signal; the
            // stored value already applies to all of them (`set_loudness`
            // updates by media path).
            if track.media_path.is_some() && !measured.insert(track.media()) {
                ids.push(track.id);
                job.finish_track(false, true, None);
                continue;
            }

            match analyze_loudness_blocks(Path::new(track.media())) {
                Ok(analysis) => {
                    db.set_loudness(track.media(), analysis.lufs, analysis.peak)?;
                    blocks.extend_from_slice(&analysis.blocks);
                    peak = peak.max(analysis.peak);
                    ids.push(track.id);
                    job.finish_track(true, false, None);
                }
                Err(error) => {
                    job.finish_track(false, false, Some(format!("{}: {error}", track.path)));
                }
            }
        }

        if !ids.is_empty()
            && let Some(loudness) = integrated_from_blocks(&blocks, peak)
        {
            db.set_album_loudness(&ids, loudness.lufs, loudness.peak)?;
        }
    }

    Ok(())
}

fn group_tracks(tracks: Vec<Track>) -> Vec<Vec<Track>> {
    let mut groups: Vec<Vec<Track>> = Vec::new();
    let mut indices: HashMap<GroupKey, usize> = HashMap::new();

    for track in tracks {
        let key = if track.album.trim().is_empty() {
            GroupKey::Single(track.id)
        } else {
            GroupKey::Album(
                track
                    .album_artist
                    .clone()
                    .unwrap_or_else(|| track.artist.clone()),
                track.album.clone(),
            )
        };

        // One hash lookup per track: the map stores the group's slot in the
        // insertion-ordered Vec, so no second key copy or removal pass is
        // needed to keep album order.
        match indices.entry(key) {
            Entry::Occupied(entry) => groups[*entry.get()].push(track),
            Entry::Vacant(entry) => {
                entry.insert(groups.len());
                groups.push(vec![track]);
            }
        }
    }

    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, album: &str, title: &str) -> Track {
        Track {
            id,
            album: album.into(),
            album_artist: Some("artist".into()),
            title: title.into(),
            ..Default::default()
        }
    }

    #[test]
    fn groups_album_tracks_and_keeps_singletons() {
        let groups = group_tracks(vec![
            track(1, "album", "a"),
            track(2, "album", "b"),
            track(3, "", "single"),
            track(4, "", "single2"),
        ]);

        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].len(), 2);
        assert_eq!(groups[1].len(), 1);
        assert_eq!(groups[2].len(), 1);
    }

    #[test]
    fn groups_keep_first_occurrence_order() {
        let groups = group_tracks(vec![
            track(1, "first", "a"),
            track(2, "second", "b"),
            track(3, "first", "c"),
            track(4, "", "single"),
        ]);

        let ids = |group: &[Track]| group.iter().map(|track| track.id).collect::<Vec<_>>();
        assert_eq!(groups.len(), 3);
        assert_eq!(ids(&groups[0]), [1, 3]);
        assert_eq!(ids(&groups[1]), [2]);
        assert_eq!(ids(&groups[2]), [4]);
    }
}
