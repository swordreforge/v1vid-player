//! Background metadata apply/rollback job, journal state machine and recovery.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::api::dto::{MetadataPlan, MetadataPlanOptions, MetadataStatus, MetadataSummary};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::metadata::journal::{
    JournalFieldChange, MetadataJournal, MetadataJournalFile, is_recoverable, journal_path,
    load_journal, new_journal_id, prune_journals, temp_file_for, valid_journals, write_journal,
};
use crate::metadata::plan::{
    BuiltMetadataPlan, PlannedFile, PlannedSidecar, ProgressUpdate, build_plan_with_progress,
};
use crate::metadata::providers::OnlineClient;
use crate::metadata::util::{fsync_dir, hash_file, now_secs, replace_file, temp_sibling};
use crate::metadata::write::{prepare_planned_rewrite, prepare_rollback_rewrite};
use crate::paths;
use crate::scan::{self, ScanOptions};

pub struct MetadataJob {
    running: AtomicBool,
    planning: AtomicBool,
    status: Mutex<MetadataStatus>,
    plan: Mutex<Option<BuiltMetadataPlan>>,
    plan_result: Mutex<Option<MetadataPlan>>,
    journal_dir: PathBuf,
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
        let (journals, errors) = valid_journals(&self.journal_dir);
        status.last_journal = journals.last().map(|(_, journal)| journal.summary());
        status.rollback_journal = journals
            .iter()
            .rev()
            .find(|(_, journal)| journal.state == "applied")
            .map(|(_, journal)| journal.summary());
        if !errors.is_empty() && status.last_error.is_none() {
            status.last_error = errors
                .first()
                .map(|(path, error)| format!("元数据日志损坏 {}: {error}", path.display()));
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
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.done = status.total;
                            status.stage_done = status.total;
                            status.stage_total = status.total;
                            status.changed = summary.changed_files;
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
                        new: change.new.clone(),
                        overwrite: change.overwrite,
                    })
                    .collect(),
                cover_added: file.cover.is_some(),
                cover_hash: file.cover.as_ref().map(|cover| cover.hash.clone()),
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
        if file.kind == "audio" {
            let temp = temp_file_for(Path::new(&file.path), &journal.id, index);
            let _ = fs::remove_file(temp);
        }
    }
}

fn rescan_for_files(db: &Db, journal: &MetadataJournal, scan_options: ScanOptions) -> Result<()> {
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
        return Err(Error::Other(format!(
            "重扫受影响文件失败：{} 个错误",
            report.errors
        )));
    }
    Ok(())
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
    let mut written_paths = Vec::new();
    let fail = |journal: &mut MetadataJournal,
                journal_dir: &Path,
                error: Error,
                job: Option<&MetadataJob>|
     -> Error {
        journal.error = Some(error.to_string());
        journal.warnings.push(error.to_string());
        let _ = write_journal(journal_dir, journal);
        let _ = rollback_journal(db, journal, journal_dir, scan_options, job);
        error
    };

    for index in 0..journal.files.len() {
        let path_string = journal.files[index].path.clone();
        let kind = journal.files[index].kind.clone();
        status_progress(job, index, total, &path_string, false);
        if kind == "audio" {
            let Some(file) = planned.get(&path_string).copied() else {
                continue;
            };
            let path = PathBuf::from(&path_string);
            let temp = temp_file_for(&path, &journal.id, index);
            let prepared = match prepare_planned_rewrite(&path, &temp, file) {
                Ok(prepared) => prepared,
                Err(error) => {
                    return Err(fail(journal, journal_dir, error, job));
                }
            };
            journal.files[index].state = "prepared".into();
            journal.files[index].after_size = Some(prepared.size);
            journal.files[index].after_mtime = Some(prepared.mtime);
            journal.files[index].after_hash = Some(prepared.hash.clone());
            journal.phase = Some("file_prepared".into());
            write_journal(journal_dir, journal)?;
            if let Err(error) = replace_file(&temp, &path)
                .map_err(Error::from)
                .and_then(|_| {
                    if let Some(parent) = path.parent() {
                        fsync_dir(parent)?;
                    }
                    Ok(())
                })
            {
                let _ = fs::remove_file(&temp);
                return Err(fail(journal, journal_dir, error, job));
            }
            journal.files[index].state = "written".into();
            journal.phase = Some("file_written".into());
            journal.updated_at = now_secs();
            write_journal(journal_dir, journal)?;
            written_paths.push(path);
            status_progress(job, index + 1, total, &path_string, true);
        } else if kind == "sidecar" {
            let Some(sidecar) = find_sidecar(plan, &path_string) else {
                continue;
            };
            let path = PathBuf::from(&path_string);
            if path.exists() {
                return Err(fail(
                    journal,
                    journal_dir,
                    Error::Other(format!("封面文件已存在，拒绝覆盖：{}", path.display())),
                    job,
                ));
            }
            let temp = temp_sibling(&path, &format!("{}-{index}", journal.id));
            let result = write_sidecar_temp(&path, &temp, &sidecar.bytes, &sidecar.hash);
            if let Err(error) = result {
                let _ = fs::remove_file(&temp);
                return Err(fail(journal, journal_dir, error, job));
            }
            // Re-check after temp is ready, then move without replacing.
            let rename_result = if path.exists() {
                Err(Error::Other(format!(
                    "封面文件已存在，拒绝覆盖：{}",
                    path.display()
                )))
            } else {
                fs::rename(&temp, &path).map_err(Error::from)
            };
            if let Err(error) = rename_result {
                let _ = fs::remove_file(&temp);
                return Err(fail(journal, journal_dir, error, job));
            }
            if let Some(parent) = path.parent() {
                let _ = fsync_dir(parent);
            }
            journal.files[index].state = "written".into();
            journal.files[index].after_size = Some(fs::metadata(&path)?.len());
            journal.files[index].after_hash = Some(sidecar.hash.clone());
            journal.phase = Some("sidecar_written".into());
            journal.updated_at = now_secs();
            write_journal(journal_dir, journal)?;
            status_progress(job, index + 1, total, &path_string, true);
        }
    }
    journal.phase = Some("files_written".into());
    write_journal(journal_dir, journal)?;
    if let Err(error) = rescan_for_files(db, journal, scan_options) {
        return Err(fail(journal, journal_dir, error, job));
    }
    journal.state = "applied".into();
    journal.phase = Some("applied".into());
    journal.error = None;
    journal.updated_at = now_secs();
    write_journal(journal_dir, journal)?;
    prune_journals(journal_dir);
    let _ = written_paths;
    Ok(MetadataSummary {
        changed_files: journal
            .files
            .iter()
            .filter(|file| file.kind == "audio" && file.state == "written")
            .count(),
        field_changes: journal.files.iter().map(|file| file.changes.len()).sum(),
        covers: journal
            .files
            .iter()
            .filter(|file| file.cover_added || file.kind == "sidecar")
            .count(),
        ..MetadataSummary::default()
    })
}

fn write_sidecar_temp(target: &Path, temp: &Path, bytes: &[u8], expected_hash: &str) -> Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let _ = fs::remove_file(temp);
    let mut file = OpenOptions::new().write(true).create_new(true).open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    if hash_file(temp)? != expected_hash {
        return Err(Error::Other("缓存的封面内容校验失败".into()));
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
    write_journal(journal_dir, journal)?;
    let total = journal.files.len();
    let mut outcome = RollbackOutcome::default();
    for index in (0..journal.files.len()).rev() {
        let file_path = journal.files[index].path.clone();
        let kind = journal.files[index].kind.clone();
        status_progress(job, index, total, &file_path, false);
        if kind == "sidecar" {
            let path = PathBuf::from(&file_path);
            if journal.files[index].state != "written" {
                // Never renamed into place (for example the target already
                // existed before apply): leave any existing file untouched.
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
                            journal.files[index]
                                .warnings
                                .push(format!("删除封面失败: {error}"));
                        }
                    }
                } else {
                    outcome.conflicts += 1;
                    let warning = format!("封面已被替换，保留：{}", path.display());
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
        let path = PathBuf::from(&file_path);
        if !path.exists() {
            outcome.conflicts += 1;
            let warning = format!("文件缺失，无法回滚：{}", path.display());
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
            let warning = format!("文件已被外部修改，保留当前内容：{}", path.display());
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
                (
                    change.field,
                    change.old.clone().filter(|value| !value.trim().is_empty()),
                )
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
                if let Err(error) = replace_file(&temp, &path)
                    .map_err(Error::from)
                    .and_then(|_| {
                        if let Some(parent) = path.parent() {
                            fsync_dir(parent)?;
                        }
                        Ok(())
                    })
                {
                    let _ = fs::remove_file(&temp);
                    journal.error = Some(error.to_string());
                    outcome.errors += 1;
                    journal.files[index].warnings.push(error.to_string());
                    write_journal(journal_dir, journal)?;
                    continue;
                }
                let _ = prepared;
                journal.files[index].state = "restored".into();
                journal.files[index].after_hash = Some(hash_file(&path)?);
                outcome.restored += 1;
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                outcome.errors += 1;
                journal.files[index].warnings.push(error.to_string());
                journal.error = Some(error.to_string());
            }
        }
        status_progress(job, index + 1, total, &file_path, true);
        write_journal(journal_dir, journal)?;
    }
    if outcome.conflicts > 0 || outcome.errors > 0 {
        journal.phase = Some("rollback_conflict".into());
        if journal.error.is_none() {
            journal.error = Some(format!(
                "回滚未完全恢复：冲突 {}，错误 {}",
                outcome.conflicts, outcome.errors
            ));
        }
        write_journal(journal_dir, journal)?;
        return Ok(outcome);
    }
    journal.phase = Some("rescan".into());
    write_journal(journal_dir, journal)?;
    rescan_for_files(db, journal, scan_options)?;
    journal.state = "rolled_back".into();
    journal.phase = Some("rolled_back".into());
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
        let vocal = db.vocal_snapshot().unwrap();
        let entry = vocal
            .entries
            .iter()
            .find(|entry| entry.path == path_string)
            .unwrap();
        assert!(
            entry.stale,
            "tag rewrite should make the old vocal result stale"
        );
        assert_eq!(entry.class, crate::api::dto::VocalClass::Vocal);

        let mut loaded = load_journal(&journal_path(&journal_dir, &journal.id).unwrap()).unwrap();
        let outcome =
            rollback_journal_blocking(&db, &mut loaded, &journal_dir, Default::default()).unwrap();
        assert_eq!(outcome.conflicts, 0, "{:?}", loaded.warnings);
        assert_eq!(loaded.state, "rolled_back");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.title.is_none());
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
    fn newer_overlapping_journal_blocks_older_rollback() {
        let base = temp_base("order");
        let a = Path::new("/music/Album/01.wav");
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
    fn existing_sidecar_before_apply_is_preserved_and_audio_rolled_back() {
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
        assert!(
            status
                .last_error
                .as_deref()
                .is_some_and(|error| error.contains("封面文件已存在")),
            "{status:?}"
        );
        assert_eq!(fs::read(&cover).unwrap(), b"user-cover");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.title.is_none(), "audio was not rolled back");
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
            Some("1"),
            "{:?}",
            proof.tags
        );
        assert!(job.start_rollback(db, None, Default::default()).unwrap());
        wait_running(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{status:?}");
        let proof = crate::metadata::probe::probe_file(&song).unwrap();
        assert!(proof.tags.track_no.is_none(), "{:?}", proof.tags);
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn read_only_file_failure_rolls_back_already_written_files() {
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
        assert!(status.errors > 0, "{status:?}");
        assert!(status.last_error.is_some(), "{status:?}");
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
            "first file was not restored after second file failure"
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
