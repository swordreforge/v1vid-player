//! Background metadata apply/rollback job, journal state machine and recovery.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::api::dto::{MetadataStatus, MetadataSummary};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::metadata::journal::{
    JournalFieldChange, MetadataJournal, MetadataJournalFile, is_recoverable, journal_path,
    load_journal, new_journal_id, prune_journals, temp_file_for, valid_journals, write_journal,
};
use crate::metadata::plan::{BuiltMetadataPlan, PlannedFile, PlannedSidecar};
use crate::metadata::util::{fsync_dir, hash_file, now_secs, replace_file, temp_sibling};
use crate::metadata::write::{prepare_planned_rewrite, prepare_rollback_rewrite};
use crate::paths;
use crate::scan::{self, ScanOptions};

pub struct MetadataJob {
    running: AtomicBool,
    status: Mutex<MetadataStatus>,
    plan: Mutex<Option<BuiltMetadataPlan>>,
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
            status: Mutex::new(MetadataStatus::default()),
            plan: Mutex::new(None),
            journal_dir,
        })
    }

    pub fn journal_dir(&self) -> &Path {
        &self.journal_dir
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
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
        {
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
                operation: Some("apply".into()),
                total,
                done: 0,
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
        {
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
            *status = MetadataStatus {
                running: true,
                operation: Some("rollback".into()),
                total: journal.files.len(),
                done: 0,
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
}
