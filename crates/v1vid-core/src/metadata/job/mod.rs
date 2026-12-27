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

mod apply;
mod journal;
mod rollback;
mod status;
#[cfg(test)]
mod tests;

use apply::*;
use journal::*;
use rollback::*;
use status::*;

const APPLY_BATCH_MAX_FILES: usize = 16;

const APPLY_BATCH_MAX_BYTES: u64 = 256 * 1024 * 1024;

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

    pub(crate) fn archive_applied_journals(
        &self,
        id: Option<&str>,
    ) -> Result<crate::api::dto::JournalArchiveResult> {
        let result = crate::metadata::journal::archive_applied_journals(&self.journal_dir, id)?;
        if let Ok(mut cache) = self.journal_status.lock() {
            *cache = JournalStatusCache::default();
        }
        Ok(result)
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
        self.start_recovery_after(db, scan_options, || false);
    }

    /// Startup recovery ordered after a preceding module's recovery (for
    /// example organize manifest/file checkpoints before metadata rescans).
    pub fn start_recovery_after(
        self: &Arc<Self>,
        db: Arc<Db>,
        scan_options: ScanOptions,
        wait_for_others: impl Fn() -> bool + Send + Sync + 'static,
    ) {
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
                while wait_for_others() {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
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
