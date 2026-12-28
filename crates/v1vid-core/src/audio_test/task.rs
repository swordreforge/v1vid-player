//! Background task and bounded report store for the read-only audio-test A1
//! IPC/CLI surface.
//!
//! The job streams selected library rows through the strict reader using a
//! bounded worker pool sized from available CPU parallelism (one logical core
//! is left for playback/UI, capped at [`MAX_AUDIO_TEST_WORKERS`]) and
//! publishes only one complete report. A new job clears the old report
//! immediately, so stale report ids and late results can never be mistaken
//! for the current run. Report order, cache reuse and cancellation semantics
//! are identical to the single-worker path.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::api::dto::{
    AudioTestAnalyzeRequest, AudioTestCategory, AudioTestDeclaredQuality, AudioTestEntry,
    AudioTestEntryStatus, AudioTestQuery, AudioTestReportPage, AudioTestReportSummary,
    AudioTestScope, AudioTestSort, AudioTestSpan, AudioTestStatus,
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
/// Upper bound on audio-test worker threads; typical desktop core counts are
/// used directly (minus one core of headroom), this only protects very large
/// servers from excessive concurrent disk/decoder memory.
pub const MAX_AUDIO_TEST_WORKERS: usize = 32;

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
        self.start_with_worker_limit(db, roots, request, None)
    }

    #[cfg(test)]
    pub(super) fn start_with_workers(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        request: AudioTestAnalyzeRequest,
        workers: usize,
    ) -> bool {
        self.start_with_worker_limit(db, roots, request, Some(workers))
    }

    fn start_with_worker_limit(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        request: AudioTestAnalyzeRequest,
        worker_limit: Option<usize>,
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
                let outcome =
                    run_audio_test_with_workers(&db, &roots, &request, &job, worker_limit);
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
        self.result_with_query(report_id, cursor, limit, &AudioTestQuery::default())
    }

    pub fn result_with_query(
        &self,
        report_id: &str,
        cursor: usize,
        limit: usize,
        query: &AudioTestQuery,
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
        let indices = audio_test_query_indices(&report.entries, query);
        let matched = indices.len();
        if cursor > matched {
            return Err(Error::Ipc(format!(
                "library.audio_test.result: cursor {cursor} exceeds matched {matched}"
            )));
        }
        let end = cursor.saturating_add(limit).min(matched);
        let entries = indices[cursor..end]
            .iter()
            .map(|&index| report.entries[index].clone())
            .collect();
        let next_cursor = (end < matched).then_some(end);
        Ok(AudioTestReportPage {
            report: report.summary.clone(),
            cursor,
            entries,
            next_cursor,
            matched,
            query: query.clone(),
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

fn entry_has_cliff(entry: &AudioTestEntry) -> bool {
    entry.evidence.as_ref().is_some_and(|evidence| {
        evidence
            .channels
            .iter()
            .any(|channel| !channel.band_limit_cliffs.is_empty())
    })
}

fn entry_max_cliff_drop(entry: &AudioTestEntry) -> f64 {
    entry
        .evidence
        .as_ref()
        .map(|evidence| {
            evidence
                .channels
                .iter()
                .flat_map(|channel| channel.band_limit_cliffs.iter())
                .map(|cliff| cliff.drop_db)
                .fold(f64::NEG_INFINITY, f64::max)
        })
        .unwrap_or(f64::NEG_INFINITY)
}

fn entry_matches_category(entry: &AudioTestEntry, category: AudioTestCategory) -> bool {
    match category {
        AudioTestCategory::All => true,
        AudioTestCategory::Cliff => entry_has_cliff(entry),
        AudioTestCategory::Mirror => entry.evidence.as_ref().is_some_and(|evidence| {
            evidence
                .channels
                .iter()
                .any(|channel| !channel.mirror_images.is_empty())
        }),
        AudioTestCategory::Tone => entry.evidence.as_ref().is_some_and(|evidence| {
            evidence
                .channels
                .iter()
                .any(|channel| channel.fixed_conversion_tones.present)
        }),
        AudioTestCategory::Insufficient => entry
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.insufficient),
        AudioTestCategory::Dsd => entry
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.dsd.is_some()),
        AudioTestCategory::Skipped => entry.status == AudioTestEntryStatus::Skipped,
        AudioTestCategory::Error => entry.status == AudioTestEntryStatus::Error,
    }
}

fn entry_matches_declared_quality(
    entry: &AudioTestEntry,
    quality: AudioTestDeclaredQuality,
) -> bool {
    match quality {
        AudioTestDeclaredQuality::All => true,
        AudioTestDeclaredQuality::HighRate => {
            entry.declared_sample_rate.is_some_and(|rate| rate > 48_000)
        }
        AudioTestDeclaredQuality::Standard => entry
            .declared_sample_rate
            .is_some_and(|rate| rate <= 48_000),
        AudioTestDeclaredQuality::Unknown => entry.declared_sample_rate.is_none(),
        AudioTestDeclaredQuality::Mismatch => match (
            entry.declared_sample_rate,
            entry.evidence.as_ref().map(|evidence| evidence.sample_rate),
        ) {
            (Some(declared), Some(observed)) => declared != observed,
            _ => false,
        },
    }
}

fn entry_matches_search(entry: &AudioTestEntry, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    [
        Some(entry.path.as_str()),
        entry.title.as_deref(),
        entry.media_path.as_deref(),
        Some(entry.entry_id.as_str()),
        entry.error_code.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|text| text.to_lowercase().contains(needle_lower))
}

/// Applies report filtering/sorting without mutating stored entries. The
/// returned indices preserve report order for equal sort keys.
pub(super) fn audio_test_query_indices(
    entries: &[AudioTestEntry],
    query: &AudioTestQuery,
) -> Vec<usize> {
    let needle_lower = query.search.trim().to_lowercase();
    let mut indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            entry_matches_category(entry, query.category)
                && entry_matches_declared_quality(entry, query.declared_quality)
                && entry_matches_search(entry, &needle_lower)
        })
        .map(|(index, _)| index)
        .collect();
    match query.sort {
        AudioTestSort::ReportOrder => {}
        AudioTestSort::MaxCliff => {
            indices.sort_by(|&left, &right| {
                entry_max_cliff_drop(&entries[right])
                    .total_cmp(&entry_max_cliff_drop(&entries[left]))
                    .then_with(|| left.cmp(&right))
            });
        }
        AudioTestSort::DeclaredRate => {
            indices.sort_by(|&left, &right| {
                let left_rate = entries[left].declared_sample_rate;
                let right_rate = entries[right].declared_sample_rate;
                let order = match (left_rate, right_rate) {
                    (Some(left), Some(right)) => right.cmp(&left),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                order.then_with(|| left.cmp(&right))
            });
        }
    }
    indices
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

/// Worker count based on available logical parallelism. One core is left for
/// playback/UI scheduling, capped at [`MAX_AUDIO_TEST_WORKERS`] and never more
/// than the number of selected entries.
pub(super) fn audio_test_worker_count(task_count: usize) -> usize {
    if task_count == 0 {
        return 0;
    }
    let cores = std::thread::available_parallelism().map_or(1, |value| value.get());
    let workers = cores.saturating_sub(1).clamp(1, MAX_AUDIO_TEST_WORKERS);
    workers.min(task_count).max(1)
}

type CacheKey = (PathBuf, Option<(u64, u64)>);

enum CacheState {
    InFlight,
    Ready(CachedOutcome),
}

enum CacheAcquire {
    Ready(CachedOutcome),
    Compute,
    Cancelled,
}

/// Single-flight cache for analysis outcomes keyed by physical media + span.
/// Concurrent entries sharing one CUE/media span wait for the owner instead of
/// decoding the same audio twice.
struct AnalysisCache {
    state: Mutex<HashMap<CacheKey, CacheState>>,
    ready: Condvar,
}

impl AnalysisCache {
    fn new() -> Self {
        Self {
            state: Mutex::new(HashMap::new()),
            ready: Condvar::new(),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, HashMap<CacheKey, CacheState>> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn acquire(&self, key: &CacheKey, cancel: &CancelFlag) -> CacheAcquire {
        let mut state = self.lock_state();
        loop {
            if cancel.is_cancelled() {
                return CacheAcquire::Cancelled;
            }
            match state.get(key) {
                Some(CacheState::Ready(outcome)) => {
                    return CacheAcquire::Ready(outcome.clone());
                }
                Some(CacheState::InFlight) => {
                    let (next, _) = self
                        .ready
                        .wait_timeout(state, Duration::from_millis(20))
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state = next;
                }
                None => {
                    state.insert(key.clone(), CacheState::InFlight);
                    return CacheAcquire::Compute;
                }
            }
        }
    }

    fn finish(&self, key: &CacheKey, outcome: &CachedOutcome) {
        let mut state = self.lock_state();
        state.insert(key.clone(), CacheState::Ready(outcome.clone()));
        self.ready.notify_all();
    }

    fn abort(&self, key: &CacheKey) {
        let mut state = self.lock_state();
        state.remove(key);
        self.ready.notify_all();
    }
}

fn process_selection(
    index: usize,
    selection: &Selection,
    roots: &[PathBuf],
    mode: crate::api::dto::AudioTestMode,
    job: &AudioTestJob,
    cache: &AnalysisCache,
) -> Option<AudioTestEntry> {
    let entry_id = format!("{:06}", index + 1);
    let track = match selection {
        Selection::Missing(path) => {
            set_current(job, path);
            let mut entry = base_entry(entry_id, path.clone(), None, None, None);
            entry.error_code = Some("not_found".into());
            entry.error = Some("曲库中不存在该路径".into());
            mark_entry(job, AudioTestEntryStatus::Error);
            return Some(entry);
        }
        Selection::Track(track) => track.as_ref(),
    };
    let mut entry = base_entry(
        entry_id,
        track.path.clone(),
        (!track.title.trim().is_empty()).then(|| track.title.clone()),
        track.sample_rate,
        track.channels,
    );
    set_current(job, &track.path);

    let source = match resolve_track(track, roots) {
        Ok(source) => source,
        Err(error) => {
            entry.error_code = Some(error.code().as_str().to_string());
            entry.error = Some(error.message().to_string());
            mark_entry(job, AudioTestEntryStatus::Error);
            return Some(entry);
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
    let outcome = match cache.acquire(&cache_key, &job.cancel) {
        CacheAcquire::Cancelled => return None,
        CacheAcquire::Ready(outcome) => outcome,
        CacheAcquire::Compute => {
            if job.cancel.is_cancelled() {
                cache.abort(&cache_key);
                return None;
            }
            let analysis = match mode {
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
                        cache.abort(&cache_key);
                        return None;
                    }
                    CachedOutcome::Error {
                        code: error.code().as_str().to_string(),
                        message: error.message().to_string(),
                    }
                }
            };
            cache.finish(&cache_key, &outcome);
            outcome
        }
    };
    match outcome {
        CachedOutcome::Ok(evidence) => {
            entry.status = AudioTestEntryStatus::Ok;
            entry.evidence = Some(evidence);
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
            mark_entry(job, outcome);
        }
    }
    Some(entry)
}

struct WorkerContext<'a> {
    selected: &'a [Selection],
    work_order: &'a [usize],
    roots: &'a [PathBuf],
    mode: crate::api::dto::AudioTestMode,
    job: &'a AudioTestJob,
    cache: &'a AnalysisCache,
    next_index: &'a AtomicUsize,
    slots: &'a [OnceLock<AudioTestEntry>],
}

fn worker_loop(context: &WorkerContext<'_>) {
    loop {
        if context.job.cancel.is_cancelled() {
            break;
        }
        let position = context.next_index.fetch_add(1, Ordering::Relaxed);
        let Some(&index) = context.work_order.get(position) else {
            break;
        };
        match process_selection(
            index,
            &context.selected[index],
            context.roots,
            context.mode,
            context.job,
            context.cache,
        ) {
            Some(entry) => {
                let _ = context.slots[index].set(entry);
            }
            None => break,
        }
    }
}

fn selection_work_size(selection: &Selection) -> u64 {
    match selection {
        Selection::Track(track) => track.size.max(1),
        Selection::Missing(_) => 0,
    }
}

fn run_audio_test_with_workers(
    db: &Db,
    roots: &[PathBuf],
    request: &AudioTestAnalyzeRequest,
    job: &AudioTestJob,
    worker_limit: Option<usize>,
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

    let slots: Vec<OnceLock<AudioTestEntry>> =
        (0..selected.len()).map(|_| OnceLock::new()).collect();
    if !selected.is_empty() {
        // Largest files start first so one huge track cannot become a long
        // tail after all smaller entries have finished.
        let mut work_order: Vec<usize> = (0..selected.len()).collect();
        work_order.sort_by_key(|&index| Reverse(selection_work_size(&selected[index])));
        let requested = worker_limit.unwrap_or_else(|| audio_test_worker_count(selected.len()));
        let worker_count = requested
            .clamp(1, MAX_AUDIO_TEST_WORKERS)
            .min(selected.len());
        let cache = AnalysisCache::new();
        let next_index = AtomicUsize::new(0);
        let context = WorkerContext {
            selected: &selected,
            work_order: &work_order,
            roots,
            mode: request.mode,
            job,
            cache: &cache,
            next_index: &next_index,
            slots: &slots,
        };
        let worker = || worker_loop(&context);
        if worker_count <= 1 {
            worker();
        } else {
            std::thread::scope(|scope| {
                for _ in 1..worker_count {
                    scope.spawn(worker);
                }
                worker();
            });
        }
    }
    if job.cancel.is_cancelled() {
        return Ok(None);
    }

    let mut entries = Vec::with_capacity(slots.len());
    for (index, slot) in slots.into_iter().enumerate() {
        let entry = slot.into_inner().ok_or_else(|| {
            Error::Other(format!("音频测试内部错误：条目 {} 未产生结果", index + 1))
        })?;
        entries.push(entry);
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
