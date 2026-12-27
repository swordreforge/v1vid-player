//! User-initiated vocal/instrumental classification job.
//!
//! The job decodes only sampled 3-second windows (seek + bounded reads),
//! scores them with `v1vid-tool`, and stores per-path rows in `track_vocal`.
//! It is never started by scanning, startup or playback.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use v1vid_tool::vocal::{self, MusicnnMtt, VocalConfig};

use crate::api::dto::{VocalEntry, VocalSource};
use crate::db::Db;
use crate::decode::Reader;
use crate::error::{Error, Result};
use crate::model::Track;

pub const VOCAL_MODEL_ID: &str = "musicnn-mtt-v1";
const VOCAL_SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VocalStatus {
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub analyzed: usize,
    pub skipped: usize,
    pub errors: usize,
    pub current: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub cancelled: bool,
}

pub struct VocalJob {
    running: AtomicBool,
    cancel: AtomicBool,
    status: Mutex<VocalStatus>,
}

impl VocalJob {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            status: Mutex::new(VocalStatus::default()),
        })
    }

    pub fn status(&self) -> VocalStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }

    /// Ask the running worker to stop before the next track.
    pub fn request_cancel(&self) -> VocalStatus {
        self.cancel.store(true, Ordering::Release);
        match self.status.lock() {
            Ok(mut status) => {
                if status.running {
                    status.cancelled = true;
                }
                status.clone()
            }
            Err(_) => VocalStatus::default(),
        }
    }

    pub fn start(self: &Arc<Self>, db: Arc<Db>, force: bool) -> bool {
        tracing::debug!("vocal analysis start force={force}");
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            tracing::debug!("vocal analysis start rejected: already running");
            return false;
        }
        self.cancel.store(false, Ordering::Release);
        if let Ok(mut status) = self.status.lock() {
            *status = VocalStatus {
                running: true,
                ..Default::default()
            };
        }

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-vocal".into())
            .spawn(move || {
                let result = run_vocal(&db, &job, force);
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

    fn mark_cancelled(&self) {
        if let Ok(mut status) = self.status.lock() {
            status.cancelled = true;
        }
    }
}

fn run_vocal(db: &Db, job: &VocalJob, force: bool) -> Result<()> {
    let model = MusicnnMtt::bundled()
        .map_err(|error| Error::Other(format!("load vocal model: {error}")))?;
    let config = VocalConfig::default();
    let tracks: Vec<Track> = db
        .list_tracks()?
        .into_iter()
        .filter(|track| !track.is_reference())
        .collect();
    let existing: HashMap<String, VocalEntry> = db
        .vocal_snapshot()?
        .entries
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    job.set_total(tracks.len());
    tracing::debug!(
        "vocal analysis loaded {} tracks force={force} existing={}",
        tracks.len(),
        existing.len()
    );

    for track in tracks {
        if job.cancel.load(Ordering::Acquire) {
            job.mark_cancelled();
            break;
        }
        job.set_current(&track);

        if let Some(entry) = existing.get(&track.path) {
            if entry.source == VocalSource::Manual {
                job.finish_track(false, true, None);
                continue;
            }
            if !force {
                job.finish_track(false, true, None);
                continue;
            }
        }

        match analyze_track(&model, &config, &track) {
            Ok(result) => {
                if let Err(error) = db.set_vocal_model(
                    &track.path,
                    result.class,
                    result.score,
                    VOCAL_MODEL_ID,
                    track.mtime,
                    track.size,
                ) {
                    job.finish_track(false, false, Some(format!("{}: {error}", track.path)));
                } else {
                    job.finish_track(true, false, None);
                }
            }
            Err(error) => {
                job.finish_track(false, false, Some(format!("{}: {error}", track.path)));
            }
        }
    }
    Ok(())
}

fn analyze_track(
    model: &MusicnnMtt,
    config: &VocalConfig,
    track: &Track,
) -> Result<vocal::TrackVocalResult> {
    let hint = track_content_hint(track);
    let outcomes = decode_and_score_windows(model, config, track)?;
    let mut scores = Vec::new();
    let mut last_error = None;
    for outcome in outcomes {
        match outcome {
            WindowOutcome::Score(score) => scores.push(score),
            WindowOutcome::Silent => {}
            WindowOutcome::DecodeError(error) => last_error = Some(error),
            WindowOutcome::ModelError(error) => {
                return Err(Error::Other(format!("vocal inference: {error}")));
            }
        }
    }
    if scores.is_empty()
        && let Some(error) = last_error
    {
        return Err(error);
    }
    vocal::classify_scores_with_hint(&scores, config, hint)
        .map_err(|error| Error::Other(format!("vocal classify: {error}")))
}

enum WindowOutcome {
    Score(f32),
    Silent,
    DecodeError(Error),
    ModelError(vocal::VocalError),
}

/// Decode and score sampled windows in parallel.
///
/// Each worker owns one `Reader` (decoders are stateful and not shared across
/// threads) and steals window indices from a shared counter, so decode and
/// model inference overlap instead of decoding the whole track first. Results
/// are stored by original window index so aggregation stays deterministic.
fn decode_and_score_windows(
    model: &MusicnnMtt,
    config: &VocalConfig,
    track: &Track,
) -> Result<Vec<WindowOutcome>> {
    let path = Path::new(track.media());
    if !path.is_file() {
        return Err(Error::Other(format!(
            "vocal source is missing: {}",
            path.display()
        )));
    }
    let starts = vocal::window_starts_ms(
        track.duration_ms,
        config.window_seconds,
        config.min_windows,
        config.max_windows,
    )
    .map_err(|error| Error::Other(error.to_string()))?;
    let window_frames = ((config.window_seconds as f64) * VOCAL_SAMPLE_RATE as f64)
        .round()
        .max(1.0) as usize;
    let silence_dbfs = config.silence_dbfs;
    let cue_span = track.cue_span();
    let track_path = track.path.as_str();

    let worker_count = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1)
        .min(starts.len().max(1));

    if worker_count <= 1 {
        let mut reader = None;
        return Ok(starts
            .iter()
            .map(|&start_ms| {
                evaluate_window(
                    model,
                    path,
                    track_path,
                    cue_span,
                    start_ms,
                    window_frames,
                    silence_dbfs,
                    &mut reader,
                )
            })
            .collect());
    }

    let next_index = std::sync::atomic::AtomicUsize::new(0);
    let starts = starts.as_slice();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..worker_count)
            .map(|_| {
                let next_index = &next_index;
                scope.spawn(move || {
                    let mut reader = None;
                    let mut results = Vec::new();
                    loop {
                        let index = next_index.fetch_add(1, Ordering::Relaxed);
                        if index >= starts.len() {
                            break;
                        }
                        let outcome = evaluate_window(
                            model,
                            path,
                            track_path,
                            cue_span,
                            starts[index],
                            window_frames,
                            silence_dbfs,
                            &mut reader,
                        );
                        results.push((index, outcome));
                    }
                    results
                })
            })
            .collect();
        let mut slots: Vec<Option<WindowOutcome>> = (0..starts.len()).map(|_| None).collect();
        for handle in handles {
            match handle.join() {
                Ok(worker_results) => {
                    for (index, outcome) in worker_results {
                        slots[index] = Some(outcome);
                    }
                }
                Err(_) => {
                    return Err(Error::Other("vocal analysis worker panicked".into()));
                }
            }
        }
        slots
            .into_iter()
            .map(|slot| {
                slot.ok_or_else(|| Error::Other("vocal analysis window was not evaluated".into()))
            })
            .collect::<Result<Vec<_>>>()
    })
}

#[allow(clippy::too_many_arguments)]
fn evaluate_window(
    model: &MusicnnMtt,
    path: &Path,
    track_path: &str,
    cue_span: Option<(u64, u64)>,
    start_ms: u64,
    window_frames: usize,
    silence_dbfs: f32,
    reader: &mut Option<Reader>,
) -> WindowOutcome {
    let decoded = (|| -> Result<Vec<f32>> {
        if reader.is_none() {
            let mut opened = Reader::open_span(path, cue_span)?;
            opened.set_target_rate(VOCAL_SAMPLE_RATE);
            *reader = Some(opened);
        }
        let opened = reader
            .as_mut()
            .ok_or_else(|| Error::Other("vocal reader is missing".into()))?;
        opened.seek(start_ms)?;
        read_mono(opened, window_frames)
    })();
    match decoded {
        Ok(samples) => {
            if samples.is_empty() || vocal::rms_dbfs(&samples) <= silence_dbfs {
                return WindowOutcome::Silent;
            }
            match model.score_window(&samples) {
                Ok(score) => WindowOutcome::Score(score),
                Err(error) => WindowOutcome::ModelError(error),
            }
        }
        Err(error) => {
            tracing::debug!("vocal window skipped for {track_path} at {start_ms} ms: {error}");
            WindowOutcome::DecodeError(error)
        }
    }
}

/// Collect explicit naming conventions from content metadata and the album
/// directory. Category buckets (`人声` / `纯音乐` / `未判定`) are deliberately
/// ignored so a previous move never feeds back into classification.
fn track_content_hint(track: &Track) -> Option<vocal::ContentHint> {
    let media = Path::new(track.media());
    let mut text = String::new();
    for part in [track.title.as_str(), track.album.as_str()] {
        if !part.trim().is_empty() {
            text.push_str(part);
            text.push(' ');
        }
    }
    if let Some(stem) = media.file_stem().and_then(|value| value.to_str()) {
        text.push_str(stem);
        text.push(' ');
    }
    let album_dir = crate::album::album_dir_for_media(media);
    if let Some(name) = album_dir.file_name().and_then(|value| value.to_str())
        && !matches!(name, "人声" | "纯音乐" | "未判定")
    {
        text.push_str(name);
    }
    vocal::text_hint(&text)
}

/// Reads at most `limit` mono frames from the stereo pipeline output.
fn read_mono(reader: &mut Reader, limit: usize) -> Result<Vec<f32>> {
    let mut mono = Vec::with_capacity(limit.min(1 << 20));
    while mono.len() < limit {
        let Some(decoded) = reader.next_audio()? else {
            break;
        };
        for frame in decoded.samples.as_chunks::<2>().0 {
            if mono.len() >= limit {
                break;
            }
            mono.push(0.5 * (frame[0] + frame[1]));
        }
    }
    Ok(mono)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::api::dto::VocalClass;

    #[test]
    fn vocal_status_defaults_to_idle() {
        let status = VocalStatus::default();
        assert!(!status.running);
        assert!(!status.cancelled);
        assert_eq!(status.done, 0);
        let job = VocalJob::new();
        assert!(!job.status().running);
        assert!(!job.request_cancel().cancelled);
    }

    fn write_pcm_wav(path: &Path) {
        let sample_rate = 16_000u32;
        // Six seconds gives two 3 s windows, covering the parallel window path.
        let samples: Vec<i16> = (0..sample_rate * 6)
            .map(|index| {
                let value =
                    (std::f32::consts::TAU * 440.0 * index as f32 / sample_rate as f32).sin();
                (value * 6000.0) as i16
            })
            .collect();
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn wait_for_job(job: &Arc<VocalJob>) -> VocalStatus {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let status = job.status();
            if !status.running {
                return status;
            }
            assert!(Instant::now() < deadline, "vocal job timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn content_hints_use_album_names_and_ignore_category_buckets() {
        let track = |path: &str, title: &str, album: &str| Track {
            path: path.into(),
            title: title.into(),
            album: album.into(),
            ..Track::default()
        };
        assert_eq!(
            track_content_hint(&track(
                "/music/Key Ingredient (Instrumental)/01.flac",
                "world.execute(me)",
                "Key Ingredient (Instrumental)",
            )),
            Some(vocal::ContentHint::Instrumental)
        );
        assert_eq!(
            track_content_hint(&track(
                "/music/Artist/Album/Disc 1/01.flac",
                "Song (伴奏)",
                "Album",
            )),
            Some(vocal::ContentHint::Instrumental)
        );
        // Merely living under a category directory after a move is not a hint.
        assert_eq!(
            track_content_hint(&track(
                "/music/纯音乐/Artist/Album/01.flac",
                "Song",
                "Album",
            )),
            None
        );
        assert_eq!(
            track_content_hint(&track("/music/纯音乐/Artist/01.flac", "Song", "Album",)),
            None
        );
        assert_eq!(
            track_content_hint(&track(
                "/music/Artist/Album/02.flac",
                "Clear (A Cappella)",
                "Album",
            )),
            Some(vocal::ContentHint::Vocal)
        );
    }

    #[test]
    fn job_classifies_once_then_skips_fresh_rows() {
        let base = std::env::temp_dir().join(format!("v1vid-vocal-job-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let db_path = base.join("library.db");
        let wav_path = base.join("tone.wav");
        write_pcm_wav(&wav_path);
        let size = std::fs::metadata(&wav_path).unwrap().len();
        let db = Arc::new(Db::open(&db_path).unwrap());
        db.upsert_track(&Track {
            path: wav_path.to_string_lossy().into_owned(),
            title: "tone".into(),
            duration_ms: 6_000,
            mtime: 1,
            size,
            ..Track::default()
        })
        .unwrap();

        let job = VocalJob::new();
        assert!(job.start(db.clone(), false));
        let status = wait_for_job(&job);
        assert_eq!(status.errors, 0, "{:?}", status.last_error);
        assert_eq!(status.analyzed, 1);
        assert_eq!(status.done, 1);
        let snapshot = db.vocal_snapshot().unwrap();
        assert_eq!(snapshot.entries.len(), 1);
        assert!(snapshot.entries[0].score.is_some());

        let job = VocalJob::new();
        assert!(job.start(db.clone(), false));
        let status = wait_for_job(&job);
        assert_eq!(status.analyzed, 0);
        assert_eq!(status.skipped, 1);

        db.set_vocal_manual(&snapshot.entries[0].path, VocalClass::Instrumental)
            .unwrap();
        let job = VocalJob::new();
        assert!(job.start(db.clone(), true));
        let status = wait_for_job(&job);
        assert_eq!(status.skipped, 1);
        let entry = &db.vocal_snapshot().unwrap().entries[0];
        assert_eq!(entry.source, VocalSource::Manual);
        assert_eq!(entry.class, VocalClass::Instrumental);

        let _ = std::fs::remove_dir_all(&base);
    }
}
