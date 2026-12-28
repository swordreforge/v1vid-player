//! Background task and bounded report store for the read-only audio-test A1
//! IPC/CLI surface.
//!
//! The worker streams selected library rows one at a time through the strict
//! reader and publishes only one complete report. A new job clears the old
//! report immediately, so stale report ids and late results can never be
//! mistaken for the current run.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::api::dto::{
    AudioTestAnalyzeRequest, AudioTestEntry, AudioTestEntryStatus, AudioTestReportPage,
    AudioTestReportSummary, AudioTestScope, AudioTestSpan, AudioTestStatus,
};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::model::Track;

use super::error::ErrorCode as AudioTestErrorCode;
use super::evidence::{ANALYZER_NAME, EvidenceReport, analyze_source, analyze_source_quick};
use super::job::{CancelFlag, StreamLimits};
use super::source::{SourceProvenance, resolve_track};

pub const MAX_AUDIO_TEST_ENTRIES: usize = 20_000;
pub const AUDIO_TEST_DEFAULT_PAGE_LIMIT: usize = 50;
pub const AUDIO_TEST_MAX_PAGE_LIMIT: usize = 50;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn new_id(prefix: &str) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    let sequence = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{millis:x}-{sequence:x}")
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[derive(Clone)]
enum CachedOutcome {
    Ok(EvidenceReport),
    Error { code: String, message: String },
}

enum Selection {
    Track(Box<Track>),
    Missing(String),
}

struct StoredReport {
    summary: AudioTestReportSummary,
    entries: Vec<AudioTestEntry>,
}

pub struct AudioTestJob {
    running: AtomicBool,
    cancel: CancelFlag,
    status: Mutex<AudioTestStatus>,
    report: Mutex<Option<StoredReport>>,
}

impl AudioTestJob {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            cancel: CancelFlag::new(),
            status: Mutex::new(AudioTestStatus::default()),
            report: Mutex::new(None),
        })
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn status(&self) -> AudioTestStatus {
        let mut status = self
            .status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default();
        status.running = self.running();
        if status.running && self.cancel.is_cancelled() {
            status.cancelled = true;
        }
        status
    }

    pub fn status_for(&self, job_id: Option<&str>) -> Result<AudioTestStatus> {
        let status = self.status();
        if let Some(job_id) = job_id
            && status.job_id.as_deref() != Some(job_id)
        {
            return Err(Error::Other("音频测试任务已过期或不存在".into()));
        }
        Ok(status)
    }

    pub fn start(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        request: AudioTestAnalyzeRequest,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.cancel.reset();
        if let Ok(mut slot) = self.report.lock() {
            *slot = None;
        }
        let job_id = new_id("audio-job");
        if let Ok(mut status) = self.status.lock() {
            *status = AudioTestStatus {
                running: true,
                job_id: Some(job_id),
                stage: Some("select".into()),
                ..AudioTestStatus::default()
            };
        }
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-audio-test".into())
            .spawn(move || {
                let outcome = run_audio_test(&db, &roots, &request, &job);
                finish_job(&job, outcome);
                job.running.store(false, Ordering::Release);
            });
        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            if let Ok(mut status) = self.status.lock() {
                status.running = false;
                status.stage = None;
                status.last_error = Some(error.to_string());
            }
            return false;
        }
        true
    }

    pub fn cancel(&self, job_id: &str) -> Result<AudioTestStatus> {
        if job_id.trim().is_empty() {
            return Err(Error::Ipc(
                "library.audio_test.cancel: missing job_id".into(),
            ));
        }
        let mut status = self
            .status
            .lock()
            .map_err(|_| Error::Other("audio-test status lock poisoned".into()))?;
        if status.job_id.as_deref() != Some(job_id) {
            return Err(Error::Other("音频测试任务已过期或不存在".into()));
        }
        if status.running {
            self.cancel.cancel();
            status.cancelled = true;
        }
        Ok(status.clone())
    }

    pub fn result(
        &self,
        report_id: &str,
        cursor: usize,
        limit: usize,
    ) -> Result<AudioTestReportPage> {
        if !(1..=AUDIO_TEST_MAX_PAGE_LIMIT).contains(&limit) {
            return Err(Error::Ipc(format!(
                "library.audio_test.result: limit must be in 1..={AUDIO_TEST_MAX_PAGE_LIMIT}"
            )));
        }
        let slot = self
            .report
            .lock()
            .map_err(|_| Error::Other("audio-test report lock poisoned".into()))?;
        let report = slot
            .as_ref()
            .ok_or_else(|| Error::Other("没有可用的音频测试报告或报告已过期".into()))?;
        if report.summary.report_id != report_id {
            return Err(Error::Other("音频测试报告已过期或不存在".into()));
        }
        if cursor > report.entries.len() {
            return Err(Error::Ipc(format!(
                "library.audio_test.result: cursor {cursor} exceeds total {}",
                report.entries.len()
            )));
        }
        let end = cursor.saturating_add(limit).min(report.entries.len());
        let entries = report.entries[cursor..end].to_vec();
        let next_cursor = (end < report.entries.len()).then_some(end);
        Ok(AudioTestReportPage {
            report: report.summary.clone(),
            cursor,
            entries,
            next_cursor,
        })
    }

    pub fn detail(&self, report_id: &str, entry_id: &str) -> Result<AudioTestEntry> {
        let slot = self
            .report
            .lock()
            .map_err(|_| Error::Other("audio-test report lock poisoned".into()))?;
        let report = slot
            .as_ref()
            .ok_or_else(|| Error::Other("没有可用的音频测试报告或报告已过期".into()))?;
        if report.summary.report_id != report_id {
            return Err(Error::Other("音频测试报告已过期或不存在".into()));
        }
        report
            .entries
            .iter()
            .find(|entry| entry.entry_id == entry_id)
            .cloned()
            .ok_or_else(|| Error::Other("音频测试条目不存在或报告已过期".into()))
    }
}

fn finish_job(job: &AudioTestJob, outcome: Result<Option<StoredReport>>) {
    match outcome {
        Ok(Some(report)) => {
            let report_id = report.summary.report_id.clone();
            if let Ok(mut slot) = job.report.lock() {
                *slot = Some(report);
            }
            if let Ok(mut status) = job.status.lock() {
                status.running = false;
                status.cancelled = false;
                status.report_id = Some(report_id);
                status.report_ready = true;
                status.stage = Some("done".into());
                status.current = None;
            }
        }
        Ok(None) => {
            if let Ok(mut slot) = job.report.lock() {
                *slot = None;
            }
            if let Ok(mut status) = job.status.lock() {
                status.running = false;
                status.cancelled = true;
                status.report_ready = false;
                status.stage = None;
                status.current = None;
            }
        }
        Err(error) => {
            if let Ok(mut slot) = job.report.lock() {
                *slot = None;
            }
            if let Ok(mut status) = job.status.lock() {
                status.running = false;
                status.report_ready = false;
                status.stage = None;
                status.current = None;
                status.last_error = Some(error.to_string());
            }
        }
    }
}

fn selection_tracks(db: &Db, request: &AudioTestAnalyzeRequest) -> Result<(u64, Vec<Selection>)> {
    let tracks = db.list_tracks()?;
    let library_revision = db.library_revision();
    let selected = match request.scope {
        AudioTestScope::Paths => {
            let by_path: HashMap<&str, &Track> = tracks
                .iter()
                .map(|track| (track.path.as_str(), track))
                .collect();
            let mut seen = HashSet::new();
            let mut selected = Vec::new();
            for path in &request.paths {
                if !seen.insert(path.clone()) {
                    continue;
                }
                match by_path.get(path.as_str()) {
                    Some(track) => selected.push(Selection::Track(Box::new((*track).clone()))),
                    None => selected.push(Selection::Missing(path.clone())),
                }
            }
            selected
        }
        AudioTestScope::HighRate => {
            let mut rows: Vec<Track> = tracks
                .into_iter()
                .filter(|track| track.sample_rate.is_some_and(|rate| rate > 48_000))
                .collect();
            rows.sort_by(|left, right| left.path.cmp(&right.path));
            rows.into_iter()
                .map(|track| Selection::Track(Box::new(track)))
                .collect()
        }
        AudioTestScope::Library => {
            let mut rows = tracks;
            rows.sort_by(|left, right| left.path.cmp(&right.path));
            rows.into_iter()
                .map(|track| Selection::Track(Box::new(track)))
                .collect()
        }
    };
    if selected.len() > MAX_AUDIO_TEST_ENTRIES {
        return Err(Error::Other(format!(
            "音频测试范围包含 {} 项，超过上限 {MAX_AUDIO_TEST_ENTRIES}，请缩小范围",
            selected.len()
        )));
    }
    Ok((library_revision, selected))
}

fn base_entry(
    entry_id: String,
    path: String,
    title: Option<String>,
    declared_sample_rate: Option<u32>,
    declared_channels: Option<u32>,
) -> AudioTestEntry {
    AudioTestEntry {
        entry_id,
        path,
        title,
        media_path: None,
        reference_id: None,
        span_ms: None,
        declared_sample_rate,
        declared_channels,
        status: AudioTestEntryStatus::Error,
        error_code: None,
        error: None,
        evidence: None,
    }
}

fn is_skipped_code(code: &str) -> bool {
    matches!(
        code,
        "unsupported_container"
            | "unsupported_codec"
            | "unsupported_sample_format"
            | "unsupported_sample_rate"
    )
}

fn mark_entry(job: &AudioTestJob, outcome: AudioTestEntryStatus) {
    if let Ok(mut status) = job.status.lock() {
        status.done = status.done.saturating_add(1);
        match outcome {
            AudioTestEntryStatus::Ok => {
                status.analyzed = status.analyzed.saturating_add(1);
            }
            AudioTestEntryStatus::Skipped => {
                status.skipped = status.skipped.saturating_add(1);
            }
            AudioTestEntryStatus::Error => {
                status.errors = status.errors.saturating_add(1);
            }
        }
        status.current = None;
    }
}

fn set_current(job: &AudioTestJob, path: &str) {
    if let Ok(mut status) = job.status.lock() {
        status.current = Some(path.to_string());
    }
}

fn run_audio_test(
    db: &Db,
    roots: &[PathBuf],
    request: &AudioTestAnalyzeRequest,
    job: &AudioTestJob,
) -> Result<Option<StoredReport>> {
    let (library_revision, selected) = selection_tracks(db, request)?;
    if let Ok(mut status) = job.status.lock() {
        status.stage = Some("analyze".into());
        status.total = selected.len();
        status.done = 0;
        status.analyzed = 0;
        status.skipped = 0;
        status.errors = 0;
    }
    if job.cancel.is_cancelled() {
        return Ok(None);
    }

    let mut entries = Vec::with_capacity(selected.len());
    let mut cache: HashMap<(PathBuf, Option<(u64, u64)>), CachedOutcome> = HashMap::new();
    for (index, selection) in selected.into_iter().enumerate() {
        if job.cancel.is_cancelled() {
            return Ok(None);
        }
        let entry_id = format!("{:06}", index + 1);
        let (track, mut entry) = match selection {
            Selection::Missing(path) => {
                set_current(job, &path);
                let mut entry = base_entry(entry_id, path.clone(), None, None, None);
                entry.error_code = Some("not_found".into());
                entry.error = Some("曲库中不存在该路径".into());
                entries.push(entry);
                mark_entry(job, AudioTestEntryStatus::Error);
                continue;
            }
            Selection::Track(track) => {
                let track = *track;
                let entry = base_entry(
                    entry_id,
                    track.path.clone(),
                    (!track.title.trim().is_empty()).then(|| track.title.clone()),
                    track.sample_rate,
                    track.channels,
                );
                (track, entry)
            }
        };
        set_current(job, &track.path);

        let source = match resolve_track(&track, roots) {
            Ok(source) => source,
            Err(error) => {
                entry.error_code = Some(error.code().as_str().to_string());
                entry.error = Some(error.message().to_string());
                entries.push(entry);
                mark_entry(job, AudioTestEntryStatus::Error);
                continue;
            }
        };
        entry.media_path = Some(source.media_path.to_string_lossy().into_owned());
        entry.span_ms = source
            .span_ms
            .map(|(start_ms, end_ms)| AudioTestSpan { start_ms, end_ms });
        if let SourceProvenance::AlbumReference { id, .. } = &source.provenance {
            entry.reference_id = Some(id.clone());
        }

        let cache_key = (source.media_path.clone(), source.span_ms);
        let outcome = if let Some(cached) = cache.get(&cache_key) {
            cached.clone()
        } else {
            let analysis = match request.mode {
                crate::api::dto::AudioTestMode::Full => {
                    analyze_source(&source, &job.cancel, StreamLimits::default())
                }
                crate::api::dto::AudioTestMode::Quick => {
                    analyze_source_quick(&source, &job.cancel, StreamLimits::default())
                }
            };
            let outcome = match analysis {
                Ok(evidence) => CachedOutcome::Ok(evidence),
                Err(error) => {
                    if error.code() == AudioTestErrorCode::Cancelled || job.cancel.is_cancelled() {
                        return Ok(None);
                    }
                    CachedOutcome::Error {
                        code: error.code().as_str().to_string(),
                        message: error.message().to_string(),
                    }
                }
            };
            cache.insert(cache_key, outcome.clone());
            outcome
        };
        match outcome {
            CachedOutcome::Ok(evidence) => {
                entry.status = AudioTestEntryStatus::Ok;
                entry.evidence = Some(evidence);
                entries.push(entry);
                mark_entry(job, AudioTestEntryStatus::Ok);
            }
            CachedOutcome::Error { code, message } => {
                let outcome = if is_skipped_code(&code) {
                    AudioTestEntryStatus::Skipped
                } else {
                    AudioTestEntryStatus::Error
                };
                entry.status = outcome;
                entry.error_code = Some(code);
                entry.error = Some(message);
                entries.push(entry);
                mark_entry(job, outcome);
            }
        }
    }
    if job.cancel.is_cancelled() {
        return Ok(None);
    }

    let analyzed = entries
        .iter()
        .filter(|entry| entry.status == AudioTestEntryStatus::Ok)
        .count();
    let skipped = entries
        .iter()
        .filter(|entry| entry.status == AudioTestEntryStatus::Skipped)
        .count();
    let errors = entries
        .iter()
        .filter(|entry| entry.status == AudioTestEntryStatus::Error)
        .count();
    let summary = AudioTestReportSummary {
        report_id: new_id("audio-report"),
        library_revision,
        algorithm_version: ANALYZER_NAME.to_string(),
        mode: request.mode,
        read_only: true,
        calibrated: false,
        complete: request.mode == crate::api::dto::AudioTestMode::Full,
        created_at: unix_seconds(),
        total: entries.len(),
        analyzed,
        skipped,
        errors,
    };
    Ok(Some(StoredReport { summary, entries }))
}
