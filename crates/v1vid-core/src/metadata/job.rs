//! Background metadata apply/rollback job, journal state machine and recovery.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::api::dto::{
    MetadataJournalSummary, MetadataPlan, MetadataPlanOptions, MetadataStatus, MetadataSummary,
};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::metadata::journal::{
    JournalFieldChange, MetadataJournal, MetadataJournalFile, is_recoverable, journal_files,
    journal_path, load_journal, new_journal_id, prune_journals, temp_file_for, valid_journals,
    write_journal,
};
use crate::metadata::plan::{
    BuiltMetadataPlan, PlannedFile, PlannedSidecar, ProgressUpdate, build_plan_with_progress,
};
use crate::metadata::providers::OnlineClient;
use crate::metadata::util::{fsync_dir, hash_file, now_secs, replace_file, temp_sibling};
use crate::metadata::write::{prepare_planned_rewrite, prepare_rollback_rewrite};
use crate::paths;
use crate::scan::{self, ScanOptions};

const APPLY_BATCH_MAX_FILES: usize = 16;
const APPLY_BATCH_MAX_BYTES: u64 = 256 * 1024 * 1024;

struct CachedJournalSummary {
    len: u64,
    modified_ns: u128,
    summary: MetadataJournalSummary,
    created_at: u64,
    id: String,
    state: String,
}

struct CachedJournalError {
    len: u64,
    modified_ns: u128,
    message: String,
}

#[derive(Default)]
struct JournalStatusCache {
    entries: HashMap<PathBuf, CachedJournalSummary>,
    errors: HashMap<PathBuf, CachedJournalError>,
}

pub struct MetadataJob {
    running: AtomicBool,
    planning: AtomicBool,
    status: Mutex<MetadataStatus>,
    plan: Mutex<Option<BuiltMetadataPlan>>,
    plan_result: Mutex<Option<MetadataPlan>>,
    journal_dir: PathBuf,
    journal_status: Mutex<JournalStatusCache>,
}

#[derive(Debug, Default)]
pub(crate) struct RollbackOutcome {
    restored: usize,
    conflicts: usize,
    errors: usize,
}

impl MetadataJob {
    pub fn new() -> Arc<Self> {
        Self::with_journal_dir(paths::metadata_journal_dir())
    }

    pub fn with_journal_dir(journal_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(MetadataStatus::default()),
            plan: Mutex::new(None),
            plan_result: Mutex::new(None),
            journal_dir,
            journal_status: Mutex::new(JournalStatusCache::default()),
        })
    }

    pub fn journal_dir(&self) -> &Path {
        &self.journal_dir
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn planning(&self) -> bool {
        self.planning.load(Ordering::Acquire)
    }

    /// True while any apply/rollback/recovery or async plan job is active.
    pub fn busy(&self) -> bool {
        self.running() || self.planning()
    }

    pub fn status(&self) -> MetadataStatus {
        let mut status = self
            .status
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();
        let (last_journal, rollback_journal, first_error) = {
            let mut cache = self
                .journal_status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cached_journal_status(&self.journal_dir, &mut cache)
        };
        status.last_journal = last_journal;
        status.rollback_journal = rollback_journal;
        if let Some(error) = first_error
            && status.last_error.is_none()
        {
            status.last_error = Some(error);
        }
        status
    }

    fn update_status(&self, update: impl FnOnce(&mut MetadataStatus)) {
        if let Ok(mut status) = self.status.lock() {
            update(&mut status);
        }
    }

    /// Inventory is synchronous; plan uses the same status fields from its
    /// background thread. They stay `running=false` so they are never
    /// confused with the file-write job.
    pub(crate) fn begin_progress(&self, operation: &str) {
        let planning = operation == "plan";
        self.update_status(|status| {
            status.planning = planning;
            status.running = false;
            status.operation = Some(operation.to_string());
            status.total = 0;
            status.done = 0;
            status.stage_done = 0;
            status.stage_total = 1;
            status.errors = 0;
            status.changed = 0;
            status.current = Some("准备中…".into());
            status.last_error = None;
        });
    }

    pub(crate) fn update_progress(&self, operation: &str, update: ProgressUpdate) {
        self.update_status(|status| {
            if status.operation.as_deref() != Some(operation) {
                return;
            }
            status.total = update.total;
            status.done = update.done;
            status.stage_done = update.stage_done;
            status.stage_total = update.stage_total;
            status.current = Some(update.current);
        });
    }

    pub(crate) fn end_progress(&self, operation: &str) {
        self.update_status(|status| {
            if status.operation.as_deref() == Some(operation) && !status.planning {
                status.operation = None;
                status.total = 0;
                status.done = 0;
                status.stage_done = 0;
                status.stage_total = 0;
                status.current = None;
            }
        });
    }

    pub(crate) fn store_plan(&self, plan: BuiltMetadataPlan) {
        if let Ok(mut slot) = self.plan.lock() {
            *slot = Some(plan);
        }
    }

    pub(crate) fn plan_for_token(&self, token: &str) -> Option<BuiltMetadataPlan> {
        self.plan.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|plan| plan.public.token == token)
                .cloned()
        })
    }

    pub fn clear_plan(&self) {
        if let Ok(mut slot) = self.plan.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = self.plan_result.lock() {
            *slot = None;
        }
    }

    pub(crate) fn take_plan_result(&self) -> Option<MetadataPlan> {
        self.plan_result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Starts a read-only plan on its own worker. Progress is visible through
    /// `status()` immediately; the final plan (or error in `last_error`) is
    /// collected via `take_plan_result()` after `planning` turns false.
    pub(crate) fn start_plan(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        options: MetadataPlanOptions,
        client: OnlineClient,
    ) -> bool {
        if self
            .planning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.running() {
            self.planning.store(false, Ordering::Release);
            self.update_status(|status| status.last_error = Some("其他元数据任务正在运行".into()));
            return false;
        }
        self.clear_plan();
        self.begin_progress("plan");
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-metadata-plan".into())
            .spawn(move || {
                let result =
                    build_plan_with_progress(&db, &roots, &options, Some(&client), &mut |update| {
                        job.update_progress("plan", update)
                    });
                match result {
                    Ok(built) => {
                        let public = built.public.clone();
                        job.store_plan(built);
                        if let Ok(mut slot) = job.plan_result.lock() {
                            *slot = Some(public);
                        }
                        job.update_status(|status| {
                            status.planning = false;
                            status.operation = None;
                            status.done = status.total;
                            status.current = Some("补全计划已生成".into());
                            status.last_error = None;
                        });
                    }
                    Err(error) => {
                        let message = error.to_string();
                        job.update_status(|status| {
                            status.planning = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += 1;
                            status.last_error = Some(message);
                        });
                    }
                }
                job.planning.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.planning.store(false, Ordering::Release);
            self.update_status(|status| {
                status.planning = false;
                status.operation = None;
                status.last_error = Some("无法启动元数据计划线程".into());
            });
            return false;
        }
        true
    }

    fn has_corrupt_journal(&self) -> Option<String> {
        let (_, errors) = valid_journals(&self.journal_dir);
        errors
            .first()
            .map(|(path, error)| format!("元数据日志损坏 {}: {error}", path.display()))
    }

    fn has_pending_journal(&self) -> Option<String> {
        let (journals, _) = valid_journals(&self.journal_dir);
        journals
            .into_iter()
            .rev()
            .find(|(_, journal)| is_recoverable(journal))
            .map(|(_, journal)| {
                format!("存在未完成的元数据日志 {}（{}）", journal.id, journal.state)
            })
    }

    pub(crate) fn recover_blocking(&self, db: &Db, scan_options: ScanOptions) -> Result<()> {
        let (journals, _) = valid_journals(&self.journal_dir);
        for (_, mut journal) in journals {
            if !is_recoverable(&journal) {
                continue;
            }
            self.update_status(|status| {
                status.operation = Some("recovery".into());
                status.current = Some(journal.id.clone());
                status.journal_id = Some(journal.id.clone());
            });
            let outcome = rollback_journal(
                db,
                &mut journal,
                &self.journal_dir,
                scan_options,
                Some(self),
            )?;
            if outcome.conflicts > 0 {
                let error = journal
                    .error
                    .clone()
                    .unwrap_or_else(|| "恢复发现外部修改冲突".into());
                return Err(Error::Other(error));
            }
        }
        Ok(())
    }

    pub fn start_recovery(self: &Arc<Self>, db: Arc<Db>, scan_options: ScanOptions) {
        if self.has_corrupt_journal().is_some() {
            let error = self.has_corrupt_journal();
            self.update_status(|status| status.last_error = error);
        }
        let (journals, _) = valid_journals(&self.journal_dir);
        if !journals.iter().any(|(_, journal)| is_recoverable(journal)) {
            return;
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        self.update_status(|status| {
            status.running = true;
            status.operation = Some("recovery".into());
            status.last_error = None;
        });
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-metadata-recover".into())
            .spawn(move || {
                let result = job.recover_blocking(&db, scan_options);
                job.running.store(false, Ordering::Release);
                job.update_status(|status| {
                    status.running = false;
                    status.operation = None;
                    status.current = None;
                    if let Err(error) = result {
                        status.last_error = Some(error.to_string());
                        status.errors += 1;
                    }
                });
            });
        if spawned.is_err() {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.last_error = Some("无法启动元数据恢复线程".into());
            });
        }
    }

    pub(crate) fn start_apply(
        self: &Arc<Self>,
        db: Arc<Db>,
        plan: BuiltMetadataPlan,
        scan_options: ScanOptions,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
            || self.planning()
        {
            self.running.store(false, Ordering::Release);
            return false;
        }
        if let Some(error) = self
            .has_corrupt_journal()
            .or_else(|| self.has_pending_journal())
        {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| status.last_error = Some(error));
            return false;
        }
        let id = new_journal_id(&self.journal_dir);
        let mut journal = journal_from_plan(&id, &plan);
        if let Err(error) = write_journal(&self.journal_dir, &mut journal) {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| status.last_error = Some(error.to_string()));
            return false;
        }
        let total = journal.files.len();
        self.update_status(|status| {
            *status = MetadataStatus {
                running: true,
                planning: false,
                operation: Some("apply".into()),
                total,
                done: 0,
                stage_done: 0,
                stage_total: total,
                changed: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id: Some(id.clone()),
                last_journal: None,
                rollback_journal: None,
            };
        });
        let job = self.clone();
        let journal_dir = self.journal_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-metadata-apply".into())
            .spawn(move || {
                let result = apply_journal(
                    &db,
                    &plan,
                    &mut journal,
                    &journal_dir,
                    scan_options,
                    Some(&job),
                );
                job.running.store(false, Ordering::Release);
                match result {
                    Ok(summary) => {
                        let failed = journal
                            .files
                            .iter()
                            .filter(|file| file.error.is_some() && file.state == "failed")
                            .count();
                        let detail = journal.error.clone();
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.done = status.total;
                            status.stage_done = status.total;
                            status.stage_total = status.total;
                            status.changed = summary.changed_files;
                            status.errors = failed;
                            status.last_error = detail;
                        });
                    }
                    Err(error) => {
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            let failed = journal
                                .files
                                .iter()
                                .filter(|file| file.error.is_some())
                                .count();
                            status.errors += failed.max(1);
                            status.last_error = Some(error.to_string());
                        });
                    }
                }
            });
        if spawned.is_err() {
            let _ = fs::remove_file(journal_path(&self.journal_dir, &id).unwrap_or_default());
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.last_error = Some("无法启动元数据写入线程".into());
            });
            return false;
        }
        true
    }

    pub fn start_rollback(
        self: &Arc<Self>,
        db: Arc<Db>,
        id: Option<String>,
        scan_options: ScanOptions,
    ) -> Result<bool> {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
            || self.planning()
        {
            self.running.store(false, Ordering::Release);
            return Ok(false);
        }
        if let Some(error) = self.has_corrupt_journal() {
            self.running.store(false, Ordering::Release);
            return Err(Error::Other(error));
        }
        let (journals, _) = valid_journals(&self.journal_dir);
        let selected = if let Some(id) = id {
            let path = journal_path(&self.journal_dir, &id)?;
            let journal = load_journal(&path)?;
            if !matches!(journal.state.as_str(), "applied" | "rolling_back") {
                self.running.store(false, Ordering::Release);
                return Err(Error::Other(format!(
                    "日志 {} 当前状态 {} 不能回滚",
                    id, journal.state
                )));
            }
            (path, journal)
        } else {
            journals
                .iter()
                .rev()
                .find(|(_, journal)| journal.state == "applied")
                .cloned()
                .ok_or_else(|| {
                    self.running.store(false, Ordering::Release);
                    Error::Other("没有可回滚的元数据写入".into())
                })?
        };
        let (path, mut journal) = selected;
        if let Some((newer_path, newer)) = newer_overlapping(&journals, &journal) {
            let _ = newer_path;
            self.running.store(false, Ordering::Release);
            return Err(Error::Other(format!(
                "存在较新的元数据日志 {}（{}）修改了重叠文件，请先回滚较新的操作",
                newer.id, newer.state
            )));
        }
        let previous_state = journal.state.clone();
        journal.state = "rolling_back".into();
        journal.phase = Some("rolling_back".into());
        journal.error = None;
        write_journal(&self.journal_dir, &mut journal)?;
        self.update_status(|status| {
            let total_files = journal.files.len();
            *status = MetadataStatus {
                running: true,
                planning: false,
                operation: Some("rollback".into()),
                total: total_files,
                done: 0,
                stage_done: 0,
                stage_total: total_files,
                changed: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id: Some(journal.id.clone()),
                last_journal: None,
                rollback_journal: None,
            };
        });
        let job = self.clone();
        let journal_dir = self.journal_dir.clone();
        let journal_path = path.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-metadata-rollback".into())
            .spawn(move || {
                let result =
                    rollback_journal(&db, &mut journal, &journal_dir, scan_options, Some(&job));
                job.running.store(false, Ordering::Release);
                match result {
                    Ok(outcome) if outcome.conflicts == 0 && outcome.errors == 0 => {
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.done = status.total;
                            status.stage_done = status.total;
                            status.stage_total = status.total;
                            status.changed = outcome.restored;
                        });
                    }
                    Ok(outcome) => {
                        let error = journal
                            .error
                            .clone()
                            .unwrap_or_else(|| "回滚存在冲突或错误".into());
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += outcome.errors.max(1);
                            status.last_error = Some(error);
                        });
                    }
                    Err(error) => {
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += 1;
                            status.last_error = Some(error.to_string());
                        });
                    }
                }
                let _ = journal_path;
            });
        if spawned.is_err() {
            if let Ok(mut journal) = load_journal(&path) {
                journal.state = previous_state;
                journal.phase = None;
                let _ = write_journal(&self.journal_dir, &mut journal);
            }
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.last_error = Some("无法启动元数据回滚线程".into());
            });
            return Err(Error::Other("无法启动元数据回滚线程".into()));
        }
        Ok(true)
    }
}

fn file_stamp(path: &Path) -> (u64, u128) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    (metadata.len(), modified)
}

fn cached_journal_status(
    dir: &Path,
    cache: &mut JournalStatusCache,
) -> (
    Option<MetadataJournalSummary>,
    Option<MetadataJournalSummary>,
    Option<String>,
) {
    let files = journal_files(dir);
    let present: HashSet<PathBuf> = files.iter().cloned().collect();
    cache.entries.retain(|path, _| present.contains(path));
    cache.errors.retain(|path, _| present.contains(path));
    for path in files {
        let (len, modified_ns) = file_stamp(&path);
        if cache
            .entries
            .get(&path)
            .is_some_and(|entry| entry.len == len && entry.modified_ns == modified_ns)
            || cache
                .errors
                .get(&path)
                .is_some_and(|entry| entry.len == len && entry.modified_ns == modified_ns)
        {
            continue;
        }
        match load_journal(&path) {
            Ok(journal) => {
                cache.errors.remove(&path);
                cache.entries.insert(
                    path,
                    CachedJournalSummary {
                        len,
                        modified_ns,
                        summary: journal.summary(),
                        created_at: journal.created_at,
                        id: journal.id,
                        state: journal.state,
                    },
                );
            }
            Err(error) => {
                cache.entries.remove(&path);
                cache.errors.insert(
                    path,
                    CachedJournalError {
                        len,
                        modified_ns,
                        message: error.to_string(),
                    },
                );
            }
        }
    }
    let mut last: Option<&CachedJournalSummary> = None;
    let mut rollback: Option<&CachedJournalSummary> = None;
    for entry in cache.entries.values() {
        let key = (entry.created_at, entry.id.as_str());
        if last.is_none_or(|current| key > (current.created_at, current.id.as_str())) {
            last = Some(entry);
        }
        if entry.state == "applied"
            && rollback.is_none_or(|current| key > (current.created_at, current.id.as_str()))
        {
            rollback = Some(entry);
        }
    }
    let first_error = cache
        .errors
        .iter()
        .min_by(|left, right| left.0.cmp(right.0))
        .map(|(path, error)| format!("元数据日志损坏 {}: {}", path.display(), error.message));
    (
        last.map(|entry| entry.summary.clone()),
        rollback.map(|entry| entry.summary.clone()),
        first_error,
    )
}

fn journal_from_plan(id: &str, plan: &BuiltMetadataPlan) -> MetadataJournal {
    let mut files = Vec::new();
    for folder in &plan.folders {
        for file in &folder.files {
            files.push(MetadataJournalFile {
                path: file.path.clone(),
                kind: "audio".into(),
                format: file.format.clone(),
                state: "planned".into(),
                before_size: Some(file.before_size),
                before_mtime: Some(file.before_mtime),
                before_hash: Some(file.before_hash.clone()),
                after_size: None,
                after_mtime: None,
                after_hash: None,
                changes: file
                    .changes
                    .iter()
                    .map(|change| JournalFieldChange {
                        field: change.field,
                        old: change.old.clone(),
                        old_total: change.old_total.clone(),
                        new: change.new.clone(),
                        overwrite: change.overwrite,
                    })
                    .collect(),
                cover_added: file.cover.is_some(),
                cover_hash: file.cover.as_ref().map(|cover| cover.hash.clone()),
                error: None,
                warnings: Vec::new(),
            });
        }
        if let Some(sidecar) = &folder.sidecar {
            files.push(MetadataJournalFile {
                path: sidecar.path.clone(),
                kind: "sidecar".into(),
                format: "jpg".into(),
                state: "planned".into(),
                before_size: None,
                before_mtime: None,
                before_hash: None,
                after_size: None,
                after_mtime: None,
                after_hash: Some(sidecar.hash.clone()),
                changes: Vec::new(),
                cover_added: true,
                cover_hash: Some(sidecar.hash.clone()),
                error: None,
                warnings: Vec::new(),
            });
        }
    }
    let now = now_secs();
    MetadataJournal {
        format: String::new(),
        version: 0,
        checksum: String::new(),
        id: id.to_string(),
        created_at: now,
        updated_at: now,
        state: "applying".into(),
        phase: Some("prepared".into()),
        files,
        error: None,
        warnings: Vec::new(),
    }
}

fn find_sidecar<'a>(plan: &'a BuiltMetadataPlan, path: &str) -> Option<&'a PlannedSidecar> {
    plan.folders
        .iter()
        .filter_map(|folder| folder.sidecar.as_ref())
        .find(|sidecar| sidecar.path == path)
}

fn status_progress(
    job: Option<&MetadataJob>,
    done: usize,
    total: usize,
    current: &str,
    changed: bool,
) {
    if let Some(job) = job {
        job.update_status(|status| {
            status.done = done;
            status.total = total;
            status.stage_done = done;
            status.stage_total = total;
            status.current = Some(current.to_string());
            if changed {
                status.changed += 1;
            }
        });
    }
}

fn cleanup_temp(journal: &MetadataJournal) {
    for (index, file) in journal.files.iter().enumerate() {
        let path = Path::new(&file.path);
        let temp = match file.kind.as_str() {
            "audio" => temp_file_for(path, &journal.id, index),
            "sidecar" => temp_sibling(path, &format!("{}-{index}", journal.id)),
            _ => continue,
        };
        let _ = fs::remove_file(temp);
    }
}

fn rescan_for_files(db: &Db, journal: &MetadataJournal, scan_options: ScanOptions) -> Result<()> {
    let touched_audio: Vec<String> = journal
        .files
        .iter()
        .filter(|file| file.kind == "audio")
        .map(|file| file.path.clone())
        .collect();
    let _ = db.delete_organize_probe_cache_paths(&touched_audio);
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for file in &journal.files {
        let path = PathBuf::from(&file.path);
        match file.kind.as_str() {
            "audio" => paths.push(path),
            "sidecar" if !scan_options.strict_covers => {
                if let Some(parent) = path.parent() {
                    dirs.push(parent.to_path_buf());
                }
            }
            _ => {}
        }
    }
    for dir in dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && scan::is_audio(&path) {
                    paths.push(path);
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        return Ok(());
    }
    let report = scan::rescan_paths(db, &paths, scan_options)?;
    if report.errors > 0 {
        let unreadable: Vec<String> = paths
            .iter()
            .filter(|path| path.is_file() && scan::read_track(path, scan_options).is_none())
            .take(10)
            .map(|path| path.display().to_string())
            .collect();
        let detail = if unreadable.is_empty() {
            String::new()
        } else {
            format!("；无法读取：{}", unreadable.join("，"))
        };
        return Err(Error::Other(format!(
            "重扫受影响文件失败：{} 个错误{detail}",
            report.errors
        )));
    }
    Ok(())
}

fn record_file_failure(journal: &mut MetadataJournal, index: usize, message: String) {
    journal.files[index].state = "failed".into();
    journal.files[index].error = Some(message.clone());
    journal.files[index].warnings.push(message);
}

fn apply_failure_details(journal: &MetadataJournal) -> Vec<String> {
    journal
        .files
        .iter()
        .filter_map(|file| file.error.clone())
        .collect()
}

fn apply_failure_summary(journal: &MetadataJournal, extra_warning: Option<&str>) -> Option<String> {
    let failures = apply_failure_details(journal);
    let mut parts = Vec::new();
    if !failures.is_empty() {
        let written = journal
            .files
            .iter()
            .filter(|file| file.state == "written")
            .count();
        let shown: Vec<String> = failures.iter().take(5).cloned().collect();
        let more = failures.len().saturating_sub(shown.len());
        let mut line = format!(
            "{} 个文件失败，{} 个文件已成功写入；失败原因：{}",
            failures.len(),
            written,
            shown.join("；")
        );
        if more > 0 {
            line.push_str(&format!("；另有 {more} 个失败，请查看元数据日志"));
        }
        parts.push(line);
    }
    if let Some(warning) = extra_warning {
        parts.push(warning.to_string());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("；"))
    }
}

fn apply_journal(
    db: &Db,
    plan: &BuiltMetadataPlan,
    journal: &mut MetadataJournal,
    journal_dir: &Path,
    scan_options: ScanOptions,
    job: Option<&MetadataJob>,
) -> Result<MetadataSummary> {
    cleanup_temp(journal);
    let mut planned: HashMap<String, &PlannedFile> = HashMap::new();
    for folder in &plan.folders {
        for file in &folder.files {
            planned.insert(file.path.clone(), file);
        }
    }
    let total = journal.files.len();

    struct PreparedBatchEntry {
        index: usize,
        path_string: String,
        path: PathBuf,
        kind: String,
        temp: PathBuf,
    }

    let mut index = 0usize;
    while index < journal.files.len() {
        let mut batch: Vec<PreparedBatchEntry> = Vec::new();
        let mut batch_bytes = 0u64;
        let mut touched = false;
        while index < journal.files.len() {
            let path_string = journal.files[index].path.clone();
            let kind = journal.files[index].kind.clone();
            if kind != "audio" && kind != "sidecar" {
                index += 1;
                continue;
            }
            touched = true;
            status_progress(job, index, total, &path_string, false);
            if kind == "audio" {
                if let Some(file) = planned.get(&path_string).copied() {
                    let path = PathBuf::from(&path_string);
                    let temp = temp_file_for(&path, &journal.id, index);
                    match prepare_planned_rewrite(&path, &temp, file) {
                        Ok(prepared) => {
                            journal.files[index].state = "prepared".into();
                            journal.files[index].after_size = Some(prepared.size);
                            journal.files[index].after_mtime = Some(prepared.mtime);
                            journal.files[index].after_hash = Some(prepared.hash);
                            batch_bytes = batch_bytes.saturating_add(prepared.size);
                            batch.push(PreparedBatchEntry {
                                index,
                                path_string,
                                path,
                                kind,
                                temp,
                            });
                        }
                        Err(error) => {
                            let _ = fs::remove_file(&temp);
                            let detail = format!(
                                "生成写入副本失败（{}，格式 {}）：{error}",
                                path.display(),
                                file.format
                            );
                            record_file_failure(journal, index, detail);
                            status_progress(job, index + 1, total, &path_string, false);
                        }
                    }
                } else {
                    let detail =
                        format!("生成写入副本失败（{}）：计划中缺少该文件条目", path_string);
                    record_file_failure(journal, index, detail);
                    status_progress(job, index + 1, total, &path_string, false);
                }
            } else if let Some(sidecar) = find_sidecar(plan, &path_string) {
                let path = PathBuf::from(&path_string);
                if path.exists() {
                    let detail = format!(
                        "写入封面失败（{}）：目标文件已存在，拒绝覆盖（原有文件保持不动）",
                        path.display()
                    );
                    record_file_failure(journal, index, detail);
                    status_progress(job, index + 1, total, &path_string, false);
                } else {
                    let temp = temp_sibling(&path, &format!("{}-{index}", journal.id));
                    match write_sidecar_temp(&path, &temp, &sidecar.bytes, &sidecar.hash) {
                        Ok(()) => {
                            journal.files[index].state = "prepared".into();
                            batch_bytes = batch_bytes.saturating_add(sidecar.bytes.len() as u64);
                            batch.push(PreparedBatchEntry {
                                index,
                                path_string,
                                path,
                                kind,
                                temp,
                            });
                        }
                        Err(error) => {
                            let _ = fs::remove_file(&temp);
                            let detail = format!("写入封面失败（{}）：{error}", path.display());
                            record_file_failure(journal, index, detail);
                            status_progress(job, index + 1, total, &path_string, false);
                        }
                    }
                }
            } else {
                let detail = format!("写入封面失败（{}）：计划中缺少该封面条目", path_string);
                record_file_failure(journal, index, detail);
                status_progress(job, index + 1, total, &path_string, false);
            }
            index += 1;
            if batch.len() >= APPLY_BATCH_MAX_FILES || batch_bytes >= APPLY_BATCH_MAX_BYTES {
                break;
            }
        }
        if !touched {
            continue;
        }
        // Persist all prepared/failed states for the batch before touching
        // any original file. Crash recovery uses each after_hash from this
        // checkpoint; batching cuts full journal rewrites from 2 per file to
        // 2 per batch.
        journal.phase = Some("batch_prepared".into());
        journal.updated_at = now_secs();
        write_journal(journal_dir, journal)?;
        if batch.is_empty() {
            continue;
        }
        for entry in batch {
            if entry.kind == "audio" {
                if let Err(error) = replace_file(&entry.temp, &entry.path) {
                    let _ = fs::remove_file(&entry.temp);
                    let detail = format!(
                        "替换原文件失败（{}）：{error}（原文件未改动）",
                        entry.path.display()
                    );
                    record_file_failure(journal, entry.index, detail);
                    status_progress(job, entry.index + 1, total, &entry.path_string, false);
                    continue;
                }
                if let Some(parent) = entry.path.parent()
                    && let Err(error) = fsync_dir(parent)
                {
                    journal.files[entry.index]
                        .warnings
                        .push(format!("同步目录失败（{}）：{error}", parent.display()));
                }
                journal.files[entry.index].state = "written".into();
                journal.files[entry.index].error = None;
                status_progress(job, entry.index + 1, total, &entry.path_string, true);
            } else {
                if entry.path.exists() {
                    let _ = fs::remove_file(&entry.temp);
                    let detail = format!(
                        "写入封面失败（{}）：目标文件已存在，拒绝覆盖（原有文件保持不动）",
                        entry.path.display()
                    );
                    record_file_failure(journal, entry.index, detail);
                    status_progress(job, entry.index + 1, total, &entry.path_string, false);
                    continue;
                }
                if let Err(error) = fs::rename(&entry.temp, &entry.path) {
                    let _ = fs::remove_file(&entry.temp);
                    let detail = format!("写入封面失败（{}）：{error}", entry.path.display());
                    record_file_failure(journal, entry.index, detail);
                    status_progress(job, entry.index + 1, total, &entry.path_string, false);
                    continue;
                }
                if let Some(parent) = entry.path.parent()
                    && let Err(error) = fsync_dir(parent)
                {
                    journal.files[entry.index]
                        .warnings
                        .push(format!("同步目录失败（{}）：{error}", parent.display()));
                }
                journal.files[entry.index].state = "written".into();
                journal.files[entry.index].error = None;
                journal.files[entry.index].after_size =
                    fs::metadata(&entry.path).ok().map(|meta| meta.len());
                if journal.files[entry.index].after_hash.is_none() {
                    journal.files[entry.index].after_hash =
                        journal.files[entry.index].cover_hash.clone();
                }
                status_progress(job, entry.index + 1, total, &entry.path_string, true);
            }
        }
        journal.phase = Some("batch_written".into());
        journal.updated_at = now_secs();
        write_journal(journal_dir, journal)?;
    }
    journal.phase = Some("files_written".into());
    write_journal(journal_dir, journal)?;
    let mut rescan_warning = None;
    if let Err(error) = rescan_for_files(db, journal, scan_options) {
        let warning = format!("文件已写入，但重扫元数据失败：{error}");
        journal.warnings.push(warning.clone());
        rescan_warning = Some(warning);
    }
    let failures = apply_failure_details(journal);
    let written_count = journal
        .files
        .iter()
        .filter(|file| file.state == "written")
        .count();
    journal.state = "applied".into();
    journal.phase = Some(if failures.is_empty() && rescan_warning.is_none() {
        "applied".into()
    } else {
        "applied_with_errors".into()
    });
    journal.error = apply_failure_summary(journal, rescan_warning.as_deref());
    journal.updated_at = now_secs();
    write_journal(journal_dir, journal)?;
    prune_journals(journal_dir);
    let summary = MetadataSummary {
        changed_files: journal
            .files
            .iter()
            .filter(|file| file.kind == "audio" && file.state == "written")
            .count(),
        field_changes: journal
            .files
            .iter()
            .filter(|file| file.kind == "audio" && file.state == "written")
            .map(|file| file.changes.len())
            .sum(),
        covers: journal
            .files
            .iter()
            .filter(|file| file.state == "written" && (file.kind == "sidecar" || file.cover_added))
            .count(),
        ..MetadataSummary::default()
    };
    // If nothing was written at all, report a hard failure to CLI callers;
    // partial success is returned as Ok and carries per-file errors in the
    // journal (and later in MetadataStatus::last_error).
    if written_count == 0
        && let Some(error) = journal.error.clone()
    {
        return Err(Error::Other(format!(
            "{error}（日志 {}，未改动任何文件）",
            journal.id
        )));
    }
    Ok(summary)
}

fn write_sidecar_temp(target: &Path, temp: &Path, bytes: &[u8], expected_hash: &str) -> Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        Error::Other(format!("创建封面目录失败（{}）：{error}", parent.display()))
    })?;
    let _ = fs::remove_file(temp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|error| {
            Error::Other(format!(
                "创建封面临时文件失败（{}）：{error}",
                temp.display()
            ))
        })?;
    file.write_all(bytes).map_err(|error| {
        Error::Other(format!(
            "写入封面临时文件失败（{}，{} 字节）：{error}",
            temp.display(),
            bytes.len()
        ))
    })?;
    file.sync_all().map_err(|error| {
        Error::Other(format!(
            "同步封面临时文件失败（{}）：{error}",
            temp.display()
        ))
    })?;
    let actual_hash = hash_file(temp).map_err(|error| {
        Error::Other(format!(
            "计算封面临时文件哈希失败（{}）：{error}",
            temp.display()
        ))
    })?;
    if actual_hash != expected_hash {
        return Err(Error::Other(format!(
            "封面内容校验不一致：{} 字节写入后哈希 {actual_hash}，计划哈希 {expected_hash}（临时文件 {}）",
            bytes.len(),
            temp.display()
        )));
    }
    Ok(())
}

fn rollback_journal(
    db: &Db,
    journal: &mut MetadataJournal,
    journal_dir: &Path,
    scan_options: ScanOptions,
    job: Option<&MetadataJob>,
) -> Result<RollbackOutcome> {
    cleanup_temp(journal);
    journal.state = "rolling_back".into();
    journal.phase = Some("rolling_back".into());
    journal.error = None;
    write_journal(journal_dir, journal)?;
    let total = journal.files.len();
    let mut outcome = RollbackOutcome::default();
    for index in (0..journal.files.len()).rev() {
        let file_path = journal.files[index].path.clone();
        let kind = journal.files[index].kind.clone();
        status_progress(job, index, total, &file_path, false);
        if kind == "sidecar" {
            let path = PathBuf::from(&file_path);
            if journal.files[index].state == "failed" {
                // Apply already refused this sidecar (for example the target
                // already existed); leave both target and failure reason as-is.
                write_journal(journal_dir, journal)?;
                continue;
            }
            let state = journal.files[index].state.clone();
            if !matches!(state.as_str(), "written" | "prepared") {
                // Never renamed into place: leave any existing file untouched.
                journal.files[index].state = if path.exists() {
                    "skipped".into()
                } else {
                    "restored".into()
                };
                write_journal(journal_dir, journal)?;
                continue;
            }
            if !path.exists() {
                journal.files[index].state = "restored".into();
            } else {
                let current_hash = hash_file(&path).ok();
                let expected = journal.files[index]
                    .after_hash
                    .clone()
                    .or_else(|| journal.files[index].cover_hash.clone());
                if expected.as_deref() == current_hash.as_deref() {
                    match fs::remove_file(&path) {
                        Ok(()) => {
                            journal.files[index].state = "restored".into();
                            outcome.restored += 1;
                        }
                        Err(error) => {
                            outcome.errors += 1;
                            let detail = format!("回滚删除封面失败（{}）：{error}", path.display());
                            journal.files[index].error = Some(detail.clone());
                            journal.files[index].warnings.push(detail.clone());
                            journal.warnings.push(detail.clone());
                            if journal.error.is_none() {
                                journal.error = Some(detail);
                            }
                        }
                    }
                } else {
                    outcome.conflicts += 1;
                    let warning = format!(
                        "回滚冲突（{}）：封面写入后被外部修改或替换，保留当前文件",
                        path.display()
                    );
                    journal.files[index].error = Some(warning.clone());
                    journal.warnings.push(warning.clone());
                    journal.files[index].warnings.push(warning);
                    journal.files[index].state = "skipped".into();
                }
            }
            write_journal(journal_dir, journal)?;
            continue;
        }
        if kind != "audio" {
            continue;
        }
        if journal.files[index].state == "failed" {
            // Apply left this file untouched; nothing to restore and keep the
            // original failure reason for the audit trail.
            write_journal(journal_dir, journal)?;
            continue;
        }
        let path = PathBuf::from(&file_path);
        if !path.exists() {
            outcome.conflicts += 1;
            let warning = format!(
                "回滚冲突（{}）：文件已不存在，无法恢复原内容",
                path.display()
            );
            journal.files[index].error = Some(warning.clone());
            journal.warnings.push(warning.clone());
            journal.files[index].warnings.push(warning);
            journal.files[index].state = "skipped".into();
            write_journal(journal_dir, journal)?;
            continue;
        }
        let current_hash = hash_file(&path).ok();
        let after_hash = journal.files[index].after_hash.clone();
        let before_hash = journal.files[index].before_hash.clone();
        if journal.files[index].state != "written" || after_hash.is_none() {
            if before_hash.is_some() && current_hash == before_hash {
                journal.files[index].state = "restored".into();
                write_journal(journal_dir, journal)?;
                continue;
            }
            if after_hash.is_some() && current_hash == after_hash {
                // A crash between rename and journal checkpoint; restore.
            } else if journal.files[index].state == "prepared" {
                // Prepared temp existed but rename did not happen; original
                // should still match before_hash.
                if current_hash == before_hash {
                    journal.files[index].state = "skipped".into();
                    write_journal(journal_dir, journal)?;
                    continue;
                }
            }
        }
        if current_hash == before_hash {
            journal.files[index].state = "restored".into();
            write_journal(journal_dir, journal)?;
            continue;
        }
        if after_hash.is_none() || current_hash != after_hash {
            outcome.conflicts += 1;
            let warning = format!(
                "回滚冲突（{}）：文件在写入后被外部修改，保留当前内容",
                path.display()
            );
            journal.files[index].error = Some(warning.clone());
            journal.warnings.push(warning.clone());
            journal.files[index].warnings.push(warning);
            journal.files[index].state = "skipped".into();
            write_journal(journal_dir, journal)?;
            continue;
        }
        let changes: Vec<_> = journal.files[index]
            .changes
            .iter()
            .map(|change| {
                let old = change
                    .old
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| {
                        if matches!(
                            change.field,
                            crate::api::dto::MetadataField::TrackNo
                                | crate::api::dto::MetadataField::DiscNo
                        ) {
                            change
                                .old_total
                                .clone()
                                .filter(|value| !value.trim().is_empty())
                                .map(|total| format!("/{total}"))
                        } else {
                            None
                        }
                    });
                (change.field, old)
            })
            .collect();
        let temp = temp_file_for(&path, &journal.id, index);
        let restored = prepare_rollback_rewrite(
            &path,
            &temp,
            &journal.files[index].format,
            &changes,
            journal.files[index].cover_added,
        );
        match restored {
            Ok(prepared) => {
                if let Err(error) = replace_file(&temp, &path) {
                    let _ = fs::remove_file(&temp);
                    let detail = format!("回滚替换原文件失败（{}）：{error}", path.display());
                    outcome.errors += 1;
                    journal.files[index].error = Some(detail.clone());
                    journal.files[index].warnings.push(detail.clone());
                    journal.warnings.push(detail.clone());
                    journal.error = Some(detail);
                    write_journal(journal_dir, journal)?;
                    continue;
                }
                if let Some(parent) = path.parent()
                    && let Err(error) = fsync_dir(parent)
                {
                    journal.files[index].warnings.push(format!(
                        "回滚后同步目录失败（{}）：{error}",
                        parent.display()
                    ));
                }
                let _ = prepared;
                journal.files[index].state = "restored".into();
                journal.files[index].error = None;
                if let Ok(hash) = hash_file(&path) {
                    journal.files[index].after_hash = Some(hash);
                }
                outcome.restored += 1;
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                let detail = format!(
                    "回滚重写文件失败（{}，格式 {}）：{error}",
                    path.display(),
                    journal.files[index].format
                );
                outcome.errors += 1;
                journal.files[index].error = Some(detail.clone());
                journal.files[index].warnings.push(detail.clone());
                journal.warnings.push(detail.clone());
                journal.error = Some(detail);
            }
        }
        status_progress(job, index + 1, total, &file_path, true);
        write_journal(journal_dir, journal)?;
    }
    journal.phase = Some("rescan".into());
    write_journal(journal_dir, journal)?;
    let rescan_result = rescan_for_files(db, journal, scan_options);
    if outcome.conflicts > 0 || outcome.errors > 0 {
        if let Err(error) = rescan_result {
            let warning = format!("回滚后重扫受影响文件失败：{error}");
            journal.warnings.push(warning.clone());
            if journal.error.is_none() {
                journal.error = Some(warning);
            }
        }
        journal.phase = Some("rollback_conflict".into());
        if journal.error.is_none() {
            journal.error = Some(format!(
                "回滚未完全恢复：冲突 {} 个文件，错误 {} 个文件（详见该日志的文件级错误）",
                outcome.conflicts, outcome.errors
            ));
        }
        write_journal(journal_dir, journal)?;
        return Ok(outcome);
    }
    rescan_result.map_err(|error| Error::Other(format!("回滚后重扫受影响文件失败：{error}")))?;
    journal.state = "rolled_back".into();
    journal.phase = Some("rolled_back".into());
    journal.error = None;
    journal.updated_at = now_secs();
    write_journal(journal_dir, journal)?;
    prune_journals(journal_dir);
    Ok(outcome)
}

fn journal_paths(journal: &MetadataJournal) -> HashSet<&str> {
    journal
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect()
}

fn newer_overlapping<'a>(
    journals: &'a [(PathBuf, MetadataJournal)],
    target: &MetadataJournal,
) -> Option<(&'a PathBuf, &'a MetadataJournal)> {
    let target_paths = journal_paths(target);
    journals.iter().rev().find_map(|(path, journal)| {
        (journal.id != target.id
            && (journal.created_at, journal.id.as_str()) > (target.created_at, target.id.as_str())
            && journal.state != "rolled_back"
            && !journal_paths(journal).is_disjoint(&target_paths))
        .then_some((path, journal))
    })
}

/// Test/helper entry point used by unit tests that do not want a worker thread.
#[cfg(test)]
pub(crate) fn apply_plan_blocking(
    db: &Db,
    plan: &BuiltMetadataPlan,
    journal_dir: &Path,
    scan_options: ScanOptions,
) -> Result<MetadataJournal> {
    let id = new_journal_id(journal_dir);
    let mut journal = journal_from_plan(&id, plan);
    write_journal(journal_dir, &mut journal)?;
    apply_journal(db, plan, &mut journal, journal_dir, scan_options, None)?;
    Ok(journal)
}

#[cfg(test)]
pub(crate) fn rollback_journal_blocking(
    db: &Db,
    journal: &mut MetadataJournal,
    journal_dir: &Path,
    scan_options: ScanOptions,
) -> Result<RollbackOutcome> {
    rollback_journal(db, journal, journal_dir, scan_options, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::dto::{MetadataAction, MetadataPlan, MetadataPlanEntry, MetadataSummary};
    use crate::metadata::plan::{PlannedFile, PlannedFolder};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_base(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "v1vid-metadata-job-{}-{}-{}",
            std::process::id(),
            name,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        base
    }

    fn write_wav(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let sample_rate = 8000u32;
        let data_len = sample_rate * 2;
        let mut bytes = Vec::new();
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
        bytes.resize(bytes.len() + data_len as usize, 0);
        fs::write(path, bytes).unwrap();
    }

    fn sample_plan(path: &Path) -> BuiltMetadataPlan {
        let before_size = fs::metadata(path).unwrap().len();
        let before_mtime = fs::metadata(path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let before_hash = hash_file(path).unwrap();
        let public = MetadataPlan {
            token: "token".into(),
            options: Default::default(),
            summary: MetadataSummary::default(),
            entries: vec![MetadataPlanEntry {
                folder: path.parent().unwrap().to_string_lossy().into_owned(),
                action: MetadataAction::Apply,
                source: Some(crate::api::dto::MetadataSource::Local),
                score: None,
                candidate: None,
                files: Vec::new(),
                reason: None,
                reason_code: None,
                warnings: Vec::new(),
            }],
        };
        BuiltMetadataPlan {
            public,
            folders: vec![PlannedFolder {
                folder: path.parent().unwrap().to_string_lossy().into_owned(),
                files: vec![PlannedFile {
                    path: path.to_string_lossy().into_owned(),
                    format: "wav".into(),
                    before_size,
                    before_mtime,
                    before_hash,
                    changes: vec![crate::api::dto::MetadataFieldChange {
                        field: crate::api::dto::MetadataField::Title,
                        old: None,
                        old_total: None,
                        new: "Title".into(),
                        overwrite: false,
                    }],
                    cover: None,
                }],
                sidecar: None,
            }],
        }
    }

    #[test]
    fn apply_writes_tags_rescans_and_rollback_restores() {
        let base = temp_base("apply");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let path_string = song.to_string_lossy().into_owned();
        db.set_loudness(&path_string, -12.5, 0.7).unwrap();
        db.store_organize_probe_cache(&[crate::db::OrganizeProbeRow {
            path: path_string.clone(),
            size: track.size,
            mtime_ns: 0,
            format: "wav".into(),
            readable: true,
            album: None,
        }])
        .unwrap();
        db.set_vocal_model(
            &path_string,
            crate::api::dto::VocalClass::Vocal,
            0.9,
            "test",
            track.mtime,
            track.size,
        )
        .unwrap();
        let plan = sample_plan(&song);
        let journal_dir = base.join("metadata");
        let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
        assert_eq!(journal.state, "applied");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert_eq!(proof.tags.title.as_deref(), Some("Title"));
        let stored = db
            .get_track_by_path(&song.to_string_lossy())
            .unwrap()
            .unwrap();
        assert_eq!(stored.title, "Title");
        assert_eq!(stored.lufs, Some(-12.5));
        assert!(
            !db.organize_probe_cache()
                .unwrap()
                .contains_key(&path_string),
            "metadata rewrite must invalidate organizer tag cache"
        );
        // Metadata rewrite is side-effect-free for vocal classification:
        // the existing model row keeps its class/source/score.
        let vocal = db.vocal_snapshot().unwrap();
        let entry = vocal
            .entries
            .iter()
            .find(|entry| entry.path == path_string)
            .unwrap();
        assert_eq!(entry.class, crate::api::dto::VocalClass::Vocal);
        assert_eq!(entry.source, crate::api::dto::VocalSource::Model);
        assert_eq!(entry.score, Some(0.9));

        let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 0, "{:?}", loaded.warnings);
        assert_eq!(loaded.state, "rolled_back");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.title.is_none());
        let vocal_after = db.vocal_snapshot().unwrap();
        let entry_after = vocal_after
            .entries
            .iter()
            .find(|entry| entry.path == path_string)
            .unwrap();
        assert_eq!(entry_after.class, crate::api::dto::VocalClass::Vocal);
        assert_eq!(entry_after.source, crate::api::dto::VocalSource::Model);
        assert_eq!(entry_after.score, Some(0.9));
        let stored = db
            .get_track_by_path(&song.to_string_lossy())
            .unwrap()
            .unwrap();
        assert_ne!(stored.title, "Title");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rollback_preserves_external_edit_and_reports_conflict() {
        let base = temp_base("cas");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let journal_dir = base.join("metadata");
        let plan = sample_plan(&song);
        let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
        let stem = song.with_file_name("01.wav");
        // Simulate an external edit after apply.
        let temp = base.join("external.wav");
        crate::metadata::util::copy_to_temp(&stem, &temp).unwrap();
        let edits = vec![crate::metadata::write::TagEdit {
            field: crate::api::dto::MetadataField::Title,
            value: Some("External".into()),
        }];
        let _ = crate::metadata::write::prepare_rewrite(&stem, &temp, "wav", &edits, None, false)
            .unwrap();
        crate::metadata::util::replace_file(&temp, &stem).unwrap();

        let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 1);
        assert_eq!(loaded.state, "rolling_back");
        assert!(loaded.error.is_some());
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert_eq!(proof.tags.title.as_deref(), Some("External"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn startup_recovery_rolls_back_interrupted_apply() {
        let base = temp_base("recover");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let plan = sample_plan(&song);
        let journal_dir = base.join("metadata");
        let id = new_journal_id(&journal_dir);
        let mut journal = journal_from_plan(&id, &plan);
        write_journal(&journal_dir, &mut journal).unwrap();
        // Simulate a crash after temp preparation and replacement.
        let temp = temp_file_for(&song, &id, 0);
        let prepared = prepare_planned_rewrite(&song, &temp, &plan.folders[0].files[0]).unwrap();
        journal.files[0].state = "prepared".into();
        journal.files[0].after_hash = Some(prepared.hash.clone());
        write_journal(&journal_dir, &mut journal).unwrap();
        replace_file(&temp, &song).unwrap();

        let job = MetadataJob::with_journal_dir(journal_dir.clone());
        job.recover_blocking(&db, Default::default()).unwrap();
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.title.is_none());
        let loaded = load_journal(&journal_path(&journal_dir, &id).unwrap()).unwrap();
        assert_eq!(loaded.state, "rolled_back");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn partial_rollback_still_rescans_restored_audio() {
        let base = temp_base("partial-rollback-rescan");
        let album = base.join("Album");
        let first = album.join("01.wav");
        let second = album.join("02.wav");
        write_wav(&first);
        write_wav(&second);
        let db = Db::open(&base.join("library.db")).unwrap();
        let mut plan = sample_plan(&first);
        let mut second_plan = sample_plan(&second);
        plan.folders[0]
            .files
            .append(&mut second_plan.folders[0].files);
        let journal_dir = base.join("metadata");
        let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
        assert_eq!(
            db.get_track_by_path(&first.to_string_lossy())
                .unwrap()
                .unwrap()
                .title,
            "Title"
        );
        assert_eq!(
            db.get_track_by_path(&second.to_string_lossy())
                .unwrap()
                .unwrap()
                .title,
            "Title"
        );

        // Edit only the first file after apply: it must conflict, while the
        // second file is restored and the DB is rescanned for both states.
        let external = base.join("external.wav");
        crate::metadata::util::copy_to_temp(&first, &external).unwrap();
        let edits = vec![crate::metadata::write::TagEdit {
            field: crate::api::dto::MetadataField::Title,
            value: Some("External".into()),
        }];
        assert!(
            crate::metadata::write::prepare_rewrite(&first, &external, "wav", &edits, None, false)
                .is_ok()
        );
        crate::metadata::util::replace_file(&external, &first).unwrap();

        let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 1);
        assert_eq!(outcome.restored, 1);
        assert_eq!(loaded.state, "rolling_back");
        assert_eq!(
            crate::metadata::probe::probe_file(&first)
                .unwrap()
                .tags
                .title
                .as_deref(),
            Some("External")
        );
        assert!(
            crate::metadata::probe::probe_file(&second)
                .unwrap()
                .tags
                .title
                .is_none()
        );
        assert_eq!(
            db.get_track_by_path(&first.to_string_lossy())
                .unwrap()
                .unwrap()
                .title,
            "External"
        );
        assert_ne!(
            db.get_track_by_path(&second.to_string_lossy())
                .unwrap()
                .unwrap()
                .title,
            "Title"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recovery_rolls_back_prepared_sidecar_and_cleans_its_temp() {
        let base = temp_base("recover-sidecar");
        let album = base.join("Album");
        fs::create_dir_all(&album).unwrap();
        let cover = album.join("cover.jpg");
        let song = album.join("01.wav");
        write_wav(&song);
        let mut plan = sample_plan(&song);
        plan.folders[0].files.clear();
        plan.folders[0].sidecar = Some(PlannedSidecar {
            path: cover.to_string_lossy().into_owned(),
            bytes: b"new-cover".to_vec(),
            source: "test".into(),
            hash: crate::metadata::util::hash_bytes(b"new-cover"),
        });
        let db = Db::open(&base.join("library.db")).unwrap();
        let journal_dir = base.join("metadata");
        let id = new_journal_id(&journal_dir);
        let mut journal = journal_from_plan(&id, &plan);
        write_journal(&journal_dir, &mut journal).unwrap();
        journal.files[0].state = "prepared".into();
        journal.phase = Some("sidecar_prepared".into());
        write_journal(&journal_dir, &mut journal).unwrap();
        let temp = temp_sibling(&cover, &format!("{}-0", journal.id));
        fs::write(&temp, b"leftover-sidecar-temp").unwrap();
        // Simulate a crash after rename but before the written checkpoint.
        fs::write(&cover, b"new-cover").unwrap();

        let job = MetadataJob::with_journal_dir(journal_dir.clone());
        job.recover_blocking(&db, Default::default()).unwrap();
        assert!(!cover.exists(), "prepared sidecar should be removed");
        assert!(!temp.exists(), "leftover sidecar temp should be removed");
        let loaded = load_journal(&journal_path(&journal_dir, &id).unwrap()).unwrap();
        assert_eq!(loaded.state, "rolled_back");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn status_cache_tracks_journal_changes_and_corruption() {
        let base = temp_base("status-cache");
        let dir = base.join("metadata");
        let mut journal = MetadataJournal {
            format: String::new(),
            version: 0,
            checksum: String::new(),
            id: "j1".into(),
            created_at: 1,
            updated_at: 1,
            state: "applying".into(),
            phase: None,
            files: Vec::new(),
            error: None,
            warnings: Vec::new(),
        };
        write_journal(&dir, &mut journal).unwrap();

        let job = MetadataJob::with_journal_dir(dir.clone());
        let status = job.status();
        assert_eq!(
            status.last_journal.as_ref().map(|j| j.state.as_str()),
            Some("applying")
        );
        assert!(status.rollback_journal.is_none());
        assert!(status.last_error.is_none());

        journal.state = "applied".into();
        write_journal(&dir, &mut journal).unwrap();
        let status = job.status();
        assert_eq!(
            status.last_journal.as_ref().map(|j| j.state.as_str()),
            Some("applied")
        );
        assert_eq!(
            status.rollback_journal.as_ref().map(|j| j.state.as_str()),
            Some("applied")
        );

        fs::write(journal_path(&dir, "j1").unwrap(), b"not a journal").unwrap();
        let status = job.status();
        assert!(status.last_journal.is_none());
        assert!(status.rollback_journal.is_none());
        assert!(
            status
                .last_error
                .as_deref()
                .is_some_and(|error| error.contains("损坏")),
            "{status:?}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn newer_overlapping_journal_blocks_older_rollback() {
        let base = temp_base("order");
        let a = PathBuf::from("music").join("Album").join("01.wav");
        let older = crate::metadata::journal::MetadataJournal {
            format: "v1vid-metadata-journal".into(),
            version: 1,
            checksum: String::new(),
            id: "older".into(),
            created_at: 1,
            updated_at: 1,
            state: "applied".into(),
            phase: None,
            files: vec![MetadataJournalFile {
                path: a.to_string_lossy().into_owned(),
                kind: "audio".into(),
                format: "wav".into(),
                state: "written".into(),
                before_size: None,
                before_mtime: None,
                before_hash: None,
                after_size: None,
                after_mtime: None,
                after_hash: None,
                changes: Vec::new(),
                cover_added: false,
                cover_hash: None,
                error: None,
                warnings: Vec::new(),
            }],
            error: None,
            warnings: Vec::new(),
        };
        let mut newer = older.clone();
        newer.id = "newer".into();
        newer.created_at = 2;
        assert!(newer_overlapping(&[(base.join("older.json"), older.clone())], &older).is_none());
        let mut newer_rolled = newer.clone();
        newer_rolled.state = "rolled_back".into();
        assert!(
            newer_overlapping(
                &[
                    (base.join("older.json"), older.clone()),
                    (base.join("newer.json"), newer_rolled),
                ],
                &older
            )
            .is_none()
        );
        assert!(
            newer_overlapping(
                &[
                    (base.join("older.json"), older.clone()),
                    (base.join("newer.json"), newer),
                ],
                &older
            )
            .is_some()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sidecar_rollback_protects_replaced_file() {
        let base = temp_base("sidecar");
        let song = base.join("Album").join("01.wav");
        let cover = base.join("Album").join("cover.jpg");
        write_wav(&song);
        fs::write(&cover, b"user-cover").unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let journal_dir = base.join("metadata");
        let id = new_journal_id(&journal_dir);
        let mut journal = MetadataJournal {
            format: "v1vid-metadata-journal".into(),
            version: 1,
            checksum: String::new(),
            id,
            created_at: 1,
            updated_at: 1,
            state: "applied".into(),
            phase: Some("applied".into()),
            files: vec![MetadataJournalFile {
                path: cover.to_string_lossy().into_owned(),
                kind: "sidecar".into(),
                format: "jpg".into(),
                state: "written".into(),
                before_size: None,
                before_mtime: None,
                before_hash: None,
                after_size: None,
                after_mtime: None,
                after_hash: Some(crate::metadata::util::hash_bytes(b"cover-bytes")),
                changes: Vec::new(),
                cover_added: true,
                cover_hash: None,
                error: None,
                warnings: Vec::new(),
            }],
            error: None,
            warnings: Vec::new(),
        };
        write_journal(&journal_dir, &mut journal).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut journal, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 1);
        assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn apply_rejects_stale_plan_and_leaves_file_untouched() {
        let base = temp_base("stale");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let plan = sample_plan(&song);
        let journal_dir = base.join("metadata");
        // An external writer changes the file after preview.
        let external = base.join("external.wav");
        crate::metadata::util::copy_to_temp(&song, &external).unwrap();
        let out = base.join("external-out.wav");
        crate::metadata::write::prepare_rewrite(
            &external,
            &out,
            "wav",
            &[crate::metadata::write::TagEdit {
                field: crate::api::dto::MetadataField::Title,
                value: Some("External".into()),
            }],
            None,
            false,
        )
        .unwrap();
        crate::metadata::util::replace_file(&out, &song).unwrap();
        let error = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap_err();
        assert!(error.to_string().contains("重新预览"), "{error}");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert_eq!(proof.tags.title.as_deref(), Some("External"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sidecar_apply_and_rollback_restores_directory() {
        let base = temp_base("sidecar-ok");
        let song = base.join("Album").join("01.wav");
        let cover = base.join("Album").join("cover.jpg");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let plan = BuiltMetadataPlan {
            public: MetadataPlan {
                token: "token".into(),
                options: Default::default(),
                summary: Default::default(),
                entries: Vec::new(),
            },
            folders: vec![PlannedFolder {
                folder: base.join("Album").to_string_lossy().into_owned(),
                files: Vec::new(),
                sidecar: Some(PlannedSidecar {
                    path: cover.to_string_lossy().into_owned(),
                    bytes: b"cover-bytes".to_vec(),
                    source: "test".into(),
                    hash: crate::metadata::util::hash_bytes(b"cover-bytes"),
                }),
            }],
        };
        let journal_dir = base.join("metadata");
        let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
        assert_eq!(journal.state, "applied");
        assert_eq!(fs::read(&cover).unwrap(), b"cover-bytes");
        let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 0);
        assert!(!cover.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn large_cover_sidecar_over_64k_applies_and_rolls_back() {
        let base = temp_base("sidecar-large");
        let album = base.join("Album");
        fs::create_dir_all(&album).unwrap();
        let song = album.join("01.wav");
        let cover = album.join("cover.jpg");
        write_wav(&song);
        // Cross the 64 KiB streaming-hash chunk boundary to catch
        // hash_bytes/hash_file mismatch regressions.
        let mut bytes = vec![0xFF, 0xD8];
        bytes.extend(std::iter::repeat_n(0xABu8, 70 * 1024));
        let hash = crate::metadata::util::hash_bytes(&bytes);
        assert_eq!(
            hash,
            crate::metadata::util::hash_file(&{
                let p = base.join("cover-source.jpg");
                fs::write(&p, &bytes).unwrap();
                p
            })
            .unwrap()
        );
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let plan = BuiltMetadataPlan {
            public: MetadataPlan {
                token: "token".into(),
                options: Default::default(),
                summary: Default::default(),
                entries: Vec::new(),
            },
            folders: vec![PlannedFolder {
                folder: album.to_string_lossy().into_owned(),
                files: Vec::new(),
                sidecar: Some(PlannedSidecar {
                    path: cover.to_string_lossy().into_owned(),
                    bytes: bytes.clone(),
                    source: "test-large".into(),
                    hash,
                }),
            }],
        };
        let journal_dir = base.join("metadata");
        let journal = apply_plan_blocking(&db, &plan, &journal_dir, Default::default()).unwrap();
        assert_eq!(journal.state, "applied");
        assert!(journal.error.is_none(), "{:?}", journal.error);
        assert_eq!(fs::read(&cover).unwrap(), bytes);
        let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 0);
        assert_eq!(outcome.errors, 0);
        assert!(!cover.exists());
        assert_eq!(loaded.state, "rolled_back");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn progress_state_is_visible_and_cleared_after_inventory() {
        let base = temp_base("progress-state");
        let job = MetadataJob::with_journal_dir(base.join("metadata"));
        job.begin_progress("inventory");
        let status = job.status();
        assert_eq!(status.operation.as_deref(), Some("inventory"));
        assert!(!status.running);
        assert_eq!(status.total, 0);
        assert_eq!(status.done, 0);
        job.update_progress(
            "inventory",
            crate::metadata::plan::ProgressUpdate {
                done: 85,
                total: 200,
                stage_done: 2,
                stage_total: 8,
                current: "盘点标签 2/8".into(),
            },
        );
        let status = job.status();
        assert_eq!(status.operation.as_deref(), Some("inventory"));
        assert_eq!(status.done, 85);
        assert_eq!(status.total, 200);
        assert_eq!(status.stage_done, 2);
        assert_eq!(status.stage_total, 8);
        assert_eq!(status.current.as_deref(), Some("盘点标签 2/8"));
        job.update_progress(
            "other",
            crate::metadata::plan::ProgressUpdate {
                done: 200,
                total: 200,
                stage_done: 1,
                stage_total: 1,
                current: "ignored".into(),
            },
        );
        assert_eq!(job.status().done, 85);
        job.end_progress("inventory");
        let status = job.status();
        assert!(status.operation.is_none());
        assert_eq!(status.total, 0);
        assert_eq!(status.done, 0);
        let _ = fs::remove_dir_all(&base);
    }

    fn wait_plan(job: &MetadataJob) {
        for _ in 0..500 {
            if !job.planning() && !job.status().planning {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("plan job did not finish");
    }

    fn wait_running(job: &MetadataJob) {
        for _ in 0..500 {
            if !job.running() && !job.status().running {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("metadata job did not finish");
    }

    #[test]
    fn async_plan_apply_and_rollback_complete_metadata_on_disk() {
        let base = temp_base("e2e");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let first = album.join("01 - First Song.wav");
        let second = album.join("02 - Second Song.wav");
        write_wav(&first);
        write_wav(&second);
        let png = include_bytes!("../../../../assets/icon/v1vid-16.png");
        fs::write(album.join("cover.png"), png).unwrap();
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        for song in [&first, &second] {
            let track = crate::scan::read_track(song, Default::default()).unwrap();
            db.upsert_track(&track).unwrap();
        }
        let journal_dir = base.join("metadata");
        let job = MetadataJob::with_journal_dir(journal_dir.clone());
        let client = OnlineClient::new(base.join("cache"));
        assert!(job.start_plan(
            db.clone(),
            vec![root.clone()],
            crate::api::dto::MetadataPlanOptions::default(),
            client,
        ));
        wait_plan(&job);
        let plan = job.take_plan_result().expect("plan result");
        assert_eq!(plan.summary.changed_files, 2, "{plan:?}");
        assert_eq!(plan.summary.covers, 2, "{plan:?}");
        let token = plan.token.clone();

        let built = job
            .plan_for_token(&token)
            .expect("built plan kept for token");
        assert!(job.start_apply(db.clone(), built, Default::default()));
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        assert_eq!(status.changed, 2);
        for song in [&first, &second] {
            let proof = crate::metadata::probe::probe_file(song).unwrap();
            assert!(proof.tags.title.is_some(), "{proof:?}");
            assert_eq!(proof.tags.album.as_deref(), Some("Album"));
            assert_eq!(proof.tags.artist.as_deref(), Some("Artist"));
            assert!(proof.has_cover, "cover not embedded in {}", song.display());
            let path = song.to_string_lossy();
            let stored = db.get_track_by_path(&path).unwrap().unwrap();
            assert!(stored.title.contains("Song"), "{stored:?}");
        }

        assert!(
            job.start_rollback(db.clone(), None, Default::default())
                .unwrap()
        );
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        for song in [&first, &second] {
            let proof = crate::metadata::probe::probe_file(song).unwrap();
            assert!(proof.tags.title.is_none(), "{proof:?}");
            assert!(proof.tags.album.is_none(), "{proof:?}");
            assert!(!proof.has_cover, "cover survived rollback");
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pending_journal_blocks_new_apply() {
        let base = temp_base("pending");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let plan = sample_plan(&song);
        let journal_dir = base.join("metadata");
        let id = new_journal_id(&journal_dir);
        let mut pending = journal_from_plan(&id, &plan);
        pending.state = "applying".into();
        write_journal(&journal_dir, &mut pending).unwrap();
        let job = MetadataJob::with_journal_dir(journal_dir);
        let started = job.start_apply(Arc::new(db), plan, Default::default());
        assert!(!started);
        let status = job.status();
        assert!(status.last_error.unwrap_or_default().contains("未完成"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_journal_blocks_apply_and_rollback_with_error() {
        let base = temp_base("corrupt-block");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let plan = sample_plan(&song);
        let journal_dir = base.join("metadata");
        fs::create_dir_all(&journal_dir).unwrap();
        fs::write(journal_dir.join("broken.json"), b"{not json").unwrap();
        let job = MetadataJob::with_journal_dir(journal_dir);
        assert!(!job.start_apply(Arc::new(db), plan, Default::default()));
        let error = job.status().last_error.unwrap_or_default();
        assert!(error.contains("损坏"), "{error}");
        let db = Db::open(&base.join("library.db")).unwrap();
        let error = job
            .start_rollback(Arc::new(db), None, Default::default())
            .unwrap_err();
        assert!(error.to_string().contains("损坏"), "{error}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recovery_cleans_leftover_temp_and_restores_untouched_file() {
        let base = temp_base("recovery-temp");
        let song = base.join("Album").join("01.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let plan = sample_plan(&song);
        let journal_dir = base.join("metadata");
        let id = new_journal_id(&journal_dir);
        let mut journal = journal_from_plan(&id, &plan);
        write_journal(&journal_dir, &mut journal).unwrap();
        let temp = temp_file_for(&song, &id, 0);
        fs::write(&temp, b"leftover temp").unwrap();
        let job = MetadataJob::with_journal_dir(journal_dir.clone());
        job.recover_blocking(&db, Default::default()).unwrap();
        assert!(!temp.exists(), "leftover temp file was not cleaned");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.title.is_none());
        let loaded = load_journal(&journal_path(&journal_dir, &id).unwrap()).unwrap();
        assert_eq!(loaded.state, "rolled_back");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn existing_sidecar_fails_but_audio_is_still_written_and_rolls_back() {
        let base = temp_base("sidecar-existing");
        let song = base.join("Album").join("01.wav");
        let cover = base.join("Album").join("cover.jpg");
        write_wav(&song);
        fs::write(&cover, b"user-cover").unwrap();
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let mut plan = sample_plan(&song);
        plan.folders[0].sidecar = Some(PlannedSidecar {
            path: cover.to_string_lossy().into_owned(),
            bytes: b"new-cover".to_vec(),
            source: "test".into(),
            hash: crate::metadata::util::hash_bytes(b"new-cover"),
        });
        let journal_dir = base.join("metadata");
        let job = MetadataJob::with_journal_dir(journal_dir);
        assert!(job.start_apply(db.clone(), plan, Default::default()));
        wait_running(&job);
        let status = job.status();
        let error = status.last_error.clone().unwrap_or_default();
        assert!(
            error.contains("写入封面失败")
                && error.contains("cover.jpg")
                && error.contains("目标文件已存在")
                && error.contains("已成功写入"),
            "{status:?}"
        );
        assert_eq!(status.errors, 1, "{status:?}");
        assert_eq!(status.changed, 1, "{status:?}");
        assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert_eq!(
            proof.tags.title.as_deref(),
            Some("Title"),
            "audio should still be written when only its sidecar fails"
        );
        let journal = status.last_journal.as_ref().unwrap();
        assert_eq!(journal.state, "applied");
        assert_eq!(journal.failed, 1, "{journal:?}");
        assert_eq!(journal.failures.len(), 1, "{journal:?}");
        assert!(journal.failures[0].path.ends_with("cover.jpg"));
        assert!(journal.failures[0].error.contains("目标文件已存在"));

        assert!(job.start_rollback(db, None, Default::default()).unwrap());
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.title.is_none(), "audio was not rolled back");
        assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
        assert_eq!(
            status
                .last_journal
                .as_ref()
                .map(|journal| journal.state.as_str()),
            Some("rolled_back")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flac_with_only_track_total_applies_track_number_and_rolls_back() {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;
        use lofty::tag::{ItemKey, Tag, TagExt};

        let base = temp_base("flac-total-e2e");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let song = album.join("01 - Track.flac");
        fs::write(&song, include_bytes!("../../tests/fixtures/tag_test.flac")).unwrap();
        {
            let tagged = lofty::read_from_path(&song).unwrap();
            let tag_type = tagged.primary_tag_type();
            let mut tag = tagged
                .primary_tag()
                .cloned()
                .unwrap_or_else(|| Tag::new(tag_type));
            tag.remove_key(ItemKey::TrackNumber);
            tag.insert_text(ItemKey::TrackTotal, "12".into());
            tag.save_to_path(&song, WriteOptions::default()).unwrap();
        }
        let before = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(before.tags.track_no.is_none(), "{:?}", before.tags);
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let job = MetadataJob::with_journal_dir(base.join("metadata"));
        let client = OnlineClient::new(base.join("cache"));
        assert!(job.start_plan(
            db.clone(),
            vec![root.clone()],
            crate::api::dto::MetadataPlanOptions::default(),
            client,
        ));
        wait_plan(&job);
        let plan = job.take_plan_result().unwrap();
        let token = plan.token.clone();
        let built = job.plan_for_token(&token).unwrap();
        assert!(job.start_apply(db.clone(), built, Default::default()));
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        assert_eq!(status.changed, 1);
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert_eq!(
            proof.tags.track_no.as_deref(),
            Some("1/12"),
            "{:?}",
            proof.tags
        );
        assert!(job.start_rollback(db, None, Default::default()).unwrap());
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.track_no.is_none(), "{:?}", proof.tags);
        assert_eq!(proof.tags.track_total.as_deref(), Some("12"));
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn read_only_file_fails_but_other_files_still_written_and_rollback_restores() {
        use std::os::unix::fs::PermissionsExt;

        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let base = temp_base("readonly");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let first = album.join("01 - First.wav");
        let second = album.join("02 - Second.wav");
        write_wav(&first);
        write_wav(&second);
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        for song in [&first, &second] {
            let track = crate::scan::read_track(song, Default::default()).unwrap();
            db.upsert_track(&track).unwrap();
        }
        fs::set_permissions(&second, fs::Permissions::from_mode(0o444)).unwrap();
        let second_bytes = fs::read(&second).unwrap();
        let job = MetadataJob::with_journal_dir(base.join("metadata"));
        let client = OnlineClient::new(base.join("cache"));
        assert!(job.start_plan(
            db.clone(),
            vec![root],
            crate::api::dto::MetadataPlanOptions::default(),
            client,
        ));
        wait_plan(&job);
        let plan = job.take_plan_result().unwrap();
        let token = plan.token.clone();
        let built = job.plan_for_token(&token).unwrap();
        assert!(job.start_apply(db.clone(), built, Default::default()));
        wait_running(&job);
        let status = job.status();
        let error = status.last_error.clone().unwrap_or_default();
        assert_eq!(status.errors, 1, "{status:?}");
        assert_eq!(status.changed, 1, "{status:?}");
        assert!(
            error.contains("02 - Second.wav")
                && error.contains("生成写入副本失败")
                && (error.contains("Permission denied") || error.contains("权限")),
            "failure must name the file, step and OS error: {error}"
        );
        let journal = status.last_journal.as_ref().unwrap();
        assert_eq!(journal.state, "applied");
        assert_eq!(journal.failed, 1, "{journal:?}");
        assert_eq!(journal.failures.len(), 1, "{journal:?}");
        assert!(journal.failures[0].path.contains("02 - Second.wav"));
        assert!(
            crate::metadata::probe::probe_file(&first)
                .unwrap()
                .tags
                .title
                .is_some(),
            "first file should stay written instead of aborting the whole apply"
        );
        assert!(cancel_none_title(&second));
        assert_eq!(fs::read(&second).unwrap(), second_bytes);

        assert!(job.start_rollback(db, None, Default::default()).unwrap());
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        assert_eq!(
            status
                .last_journal
                .as_ref()
                .map(|journal| journal.state.as_str()),
            Some("rolled_back"),
            "{status:?}"
        );
        assert!(
            cancel_none_title(&first),
            "first file was not restored during explicit rollback"
        );
        assert!(cancel_none_title(&second));
        assert_eq!(fs::read(&second).unwrap(), second_bytes);
        let _ = fs::set_permissions(&second, fs::Permissions::from_mode(0o644));
        let _ = fs::remove_dir_all(&base);
    }

    fn cancel_none_title(path: &Path) -> bool {
        crate::metadata::probe::probe_file(path)
            .ok()
            .is_some_and(|proof| proof.tags.title.is_none())
    }

    #[test]
    fn all_supported_fixture_formats_complete_and_roll_back_through_job() {
        let base = temp_base("all-formats");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        fs::write(
            album.join("cover.png"),
            include_bytes!("../../../../assets/icon/v1vid-16.png"),
        )
        .unwrap();
        let formats: &[(&str, &[u8])] = &[
            ("flac", include_bytes!("../../tests/fixtures/tag_test.flac")),
            ("mp3", include_bytes!("../../tests/fixtures/tag_test.mp3")),
            ("m4a", include_bytes!("../../tests/fixtures/tag_test.m4a")),
            (
                "opus",
                include_bytes!("../../tests/fixtures/opus_quad.opus"),
            ),
        ];
        let mut paths = Vec::new();
        for (index, (format, bytes)) in formats.iter().enumerate() {
            let path = album.join(format!("{:02} - Fixture {format}.{format}", index + 1));
            fs::write(&path, bytes).unwrap();
            paths.push(path);
        }
        let wav = album.join("05 - Fixture wav.wav");
        write_wav(&wav);
        paths.push(wav);
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        for path in &paths {
            let track = crate::scan::read_track(path, Default::default()).unwrap();
            db.upsert_track(&track).unwrap();
        }
        let job = MetadataJob::with_journal_dir(base.join("metadata"));
        let client = OnlineClient::new(base.join("cache"));
        assert!(job.start_plan(
            db.clone(),
            vec![root],
            crate::api::dto::MetadataPlanOptions::default(),
            client,
        ));
        wait_plan(&job);
        let plan = job.take_plan_result().unwrap();
        assert_eq!(plan.summary.changed_files, 5, "{plan:?}");
        let token = plan.token.clone();
        let built = job.plan_for_token(&token).unwrap();
        assert!(job.start_apply(db.clone(), built, Default::default()));
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        assert_eq!(status.changed, 5);
        for path in &paths {
            let proof = crate::metadata::probe::probe_file(path).unwrap();
            assert!(proof.tags.title.is_some(), "{}", path.display());
            assert!(proof.tags.album.is_some(), "{}", path.display());
            assert!(proof.has_cover, "{}", path.display());
        }
        assert!(job.start_rollback(db, None, Default::default()).unwrap());
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        for path in &paths {
            let proof = crate::metadata::probe::probe_file(path).unwrap();
            assert!(proof.tags.title.is_none(), "{}", path.display());
            assert!(proof.tags.album.is_none(), "{}", path.display());
            assert!(!proof.has_cover, "{}", path.display());
        }
        let _ = fs::remove_dir_all(&base);
    }
}
