//! Quarantine preview, permanent purge planning and irreversible deletion.
//!
//! Purging is an independent explicit operation: an applied journal is first
//! marked `purging`, every quarantined file is verified against its recorded
//! path/size/SHA-256 before anything is unlinked, and the journal then becomes
//! `purged` (permanently non-rollbackable). A crash during deletion is finished
//! by startup recovery using the same verified-file rules.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::api::dto::{
    SlimPlanConflict, SlimPurgePlan, SlimPurgePlanEntry, SlimPurgePlanSummary, SlimPurgeRequest,
    SlimQuarantineEntry, SlimQuarantineList, SlimQuarantineOperation,
};
use crate::error::{Error, Result};

use super::SlimPaths;
use super::hash::{sha256_file, sha256_str};
use super::job::SlimJob;
use super::journal::{
    self, SlimJournal, SlimJournalEntry, now_secs, prune_journals, scan_journals, write_journal,
};

#[derive(Debug, Clone)]
pub(crate) struct BuiltPurgePlan {
    pub public: SlimPurgePlan,
}

#[derive(Debug)]
struct PurgeValidationError {
    code: &'static str,
    message: String,
}

impl PurgeValidationError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(directory) = fs::File::open(parent)
    {
        let _ = directory.sync_all();
    }
}

fn canonical_quarantine_root(paths: &SlimPaths) -> Result<PathBuf> {
    fs::canonicalize(&paths.quarantine_root).map_err(|error| {
        Error::Other(format!(
            "隔离目录不可用 {}：{error}",
            paths.quarantine_root.display()
        ))
    })
}

fn verify_quarantine_inside_root(paths: &SlimPaths, path: &Path) -> Result<PathBuf> {
    let root = canonical_quarantine_root(paths)?;
    let canonical = fs::canonicalize(path)
        .map_err(|error| Error::Other(format!("隔离文件不可读 {}：{error}", path.display())))?;
    if canonical == root || !canonical.starts_with(&root) {
        return Err(Error::Other(format!(
            "隔离路径不在隔离区内，拒绝永久删除：{}",
            path.display()
        )));
    }
    Ok(canonical)
}

fn validate_quarantine_file(
    paths: &SlimPaths,
    entry: &SlimJournalEntry,
) -> std::result::Result<(), PurgeValidationError> {
    let path = Path::new(&entry.quarantine_path);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(PurgeValidationError::new(
                "quarantine_missing",
                format!("隔离文件缺失：{}", path.display()),
            ));
        }
        Err(error) => {
            return Err(PurgeValidationError::new(
                "quarantine_unreadable",
                format!("无法读取隔离文件 {}：{error}", path.display()),
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(PurgeValidationError::new(
            "quarantine_not_regular",
            format!("隔离路径不是普通文件：{}", path.display()),
        ));
    }
    if let Err(error) = verify_quarantine_inside_root(paths, path) {
        return Err(PurgeValidationError::new(
            "path_outside_quarantine",
            error.to_string(),
        ));
    }
    if metadata.len() != entry.size {
        return Err(PurgeValidationError::new(
            "quarantine_size_changed",
            format!(
                "隔离文件大小已变化：{}（{} != {}）",
                path.display(),
                metadata.len(),
                entry.size
            ),
        ));
    }
    let actual = match sha256_file(path, &|| false) {
        Ok(Some(hash)) => hash,
        Ok(None) => {
            return Err(PurgeValidationError::new(
                "quarantine_hash_failed",
                format!("隔离文件哈希被取消：{}", path.display()),
            ));
        }
        Err(error) => {
            return Err(PurgeValidationError::new(
                "quarantine_hash_failed",
                format!("隔离文件哈希失败 {}：{error}", path.display()),
            ));
        }
    };
    if actual != entry.remove_hash {
        return Err(PurgeValidationError::new(
            "quarantine_hash_changed",
            format!("隔离文件内容已变化，拒绝永久删除：{}", path.display()),
        ));
    }
    Ok(())
}

fn list_entry_status(
    journal: &SlimJournal,
    entry: &SlimJournalEntry,
) -> (String, Option<String>, Option<u64>) {
    let path = Path::new(&entry.quarantine_path);
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => (
            "not_regular".into(),
            Some(format!("隔离路径不是普通文件：{}", path.display())),
            None,
        ),
        Ok(metadata) => {
            let len = metadata.len();
            if len != entry.size {
                (
                    "size_changed".into(),
                    Some(format!("实际 {} 字节，日志 {} 字节", len, entry.size)),
                    Some(len),
                )
            } else {
                ("present".into(), None, Some(len))
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if journal.state == "purged" || entry.state == "purged" {
                ("purged".into(), None, None)
            } else {
                (
                    "missing".into(),
                    Some(format!("隔离文件缺失：{}", path.display())),
                    None,
                )
            }
        }
        Err(error) => (
            "unreadable".into(),
            Some(format!("无法读取隔离文件 {}：{error}", path.display())),
            None,
        ),
    }
}

pub(crate) fn quarantine_list(paths: &SlimPaths) -> SlimQuarantineList {
    let journals = scan_journals(&paths.journal_dir);
    let mut operations = Vec::with_capacity(journals.len());
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    let mut purgeable_files = 0usize;
    let mut purgeable_bytes = 0u64;

    for (_, journal) in journals.into_iter().rev() {
        let summary = journal::summary(&journal);
        let mut entries = Vec::with_capacity(journal.entries.len());
        let mut quarantined_files = 0usize;
        let mut quarantined_bytes = 0u64;
        let mut all_present = !journal.entries.is_empty();
        for entry in &journal.entries {
            let (status, detail, present_len) = list_entry_status(&journal, entry);
            if let Some(len) = present_len {
                quarantined_files += 1;
                quarantined_bytes = quarantined_bytes.saturating_add(len);
            }
            if status != "present" {
                all_present = false;
            }
            entries.push(SlimQuarantineEntry {
                journal_id: journal.id.clone(),
                remove_path: entry.remove_path.clone(),
                quarantine_path: entry.quarantine_path.clone(),
                size: entry.size,
                hash: entry.remove_hash.clone(),
                state: entry.state.clone(),
                status,
                detail,
            });
        }
        let purgeable = journal.state == "applied" && all_present;
        total_files = total_files.saturating_add(quarantined_files);
        total_bytes = total_bytes.saturating_add(quarantined_bytes);
        if purgeable {
            purgeable_files += journal.entries.len();
            purgeable_bytes = purgeable_bytes.saturating_add(journal.bytes);
        }
        operations.push(SlimQuarantineOperation {
            id: journal.id.clone(),
            state: journal.state.clone(),
            phase: summary.phase.clone(),
            created_at: summary.created_at,
            updated_at: summary.updated_at,
            files: summary.files,
            moved: summary.moved,
            bytes: summary.bytes,
            quarantined_files,
            quarantined_bytes,
            purgeable,
            error: summary.error.clone(),
            entries,
        });
    }

    SlimQuarantineList {
        operations,
        total_files,
        total_bytes,
        purgeable_files,
        purgeable_bytes,
    }
}

fn purge_token(journals: &[SlimJournal]) -> String {
    let mut canonical = String::from("v1vid-slim-purge-v1\0");
    for journal in journals {
        canonical.push_str(&journal.id);
        canonical.push('\0');
        canonical.push_str(&journal.checksum);
        canonical.push('\0');
        for entry in &journal.entries {
            canonical.push_str(&entry.quarantine_path);
            canonical.push('\0');
            canonical.push_str(&entry.size.to_string());
            canonical.push('\0');
            canonical.push_str(&entry.remove_hash);
            canonical.push('\0');
        }
    }
    sha256_str(&canonical)
}

fn build_from_journals(
    paths: &SlimPaths,
    selected: Vec<SlimJournal>,
    mut conflicts: Vec<SlimPlanConflict>,
) -> SlimPurgePlan {
    let mut ids = Vec::with_capacity(selected.len());
    let mut entries = Vec::new();
    for journal in &selected {
        ids.push(journal.id.clone());
        if journal.state != "applied" {
            conflicts.push(SlimPlanConflict {
                path: journal.id.clone(),
                code: "journal_not_applied".into(),
                message: format!(
                    "日志状态为 {}，只有已移出的操作可以永久清空隔离文件",
                    journal.state
                ),
            });
            continue;
        }
        if journal.entries.is_empty() {
            conflicts.push(SlimPlanConflict {
                path: journal.id.clone(),
                code: "journal_empty".into(),
                message: "日志没有隔离条目，无需清空".into(),
            });
            continue;
        }
        let mut journal_entries = Vec::with_capacity(journal.entries.len());
        let mut journal_valid = true;
        for entry in &journal.entries {
            match validate_quarantine_file(paths, entry) {
                Ok(()) => journal_entries.push(SlimPurgePlanEntry {
                    journal_id: journal.id.clone(),
                    remove_path: entry.remove_path.clone(),
                    quarantine_path: entry.quarantine_path.clone(),
                    size: entry.size,
                    hash: entry.remove_hash.clone(),
                }),
                Err(error) => {
                    journal_valid = false;
                    conflicts.push(SlimPlanConflict {
                        path: entry.quarantine_path.clone(),
                        code: error.code.into(),
                        message: error.message,
                    });
                }
            }
        }
        if journal_valid {
            entries.extend(journal_entries);
        }
    }
    let bytes = entries.iter().map(|entry| entry.size).sum();
    let summary = SlimPurgePlanSummary {
        operations: ids.len(),
        files: entries.len(),
        bytes,
        conflicts: conflicts.len(),
    };
    let token = if conflicts.is_empty() {
        purge_token(&selected)
    } else {
        String::new()
    };
    SlimPurgePlan {
        quarantine_root: paths.quarantine_root.to_string_lossy().into_owned(),
        token,
        ids,
        entries,
        conflicts,
        summary,
    }
}

pub(crate) fn build_plan(paths: &SlimPaths, request: &SlimPurgeRequest) -> Result<BuiltPurgePlan> {
    if request.all && !request.ids.is_empty() {
        return Err(Error::Other("清空计划请求不能同时指定 ids 与 all".into()));
    }
    let journals = scan_journals(&paths.journal_dir);
    if request.all {
        let mut selected: Vec<SlimJournal> = journals
            .into_iter()
            .map(|(_, journal)| journal)
            .filter(|journal| journal.state == "applied")
            .collect();
        if selected.is_empty() {
            return Err(Error::Other("隔离区没有可清空的已移出操作".into()));
        }
        selected.sort_by(|left, right| left.id.cmp(&right.id));
        return Ok(BuiltPurgePlan {
            public: build_from_journals(paths, selected, Vec::new()),
        });
    }
    if request.ids.is_empty() {
        return Err(Error::Other("没有选择要清空的隔离操作".into()));
    }
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    let mut initial_conflicts = Vec::new();
    for id in &request.ids {
        if !seen.insert(id.as_str()) {
            return Err(Error::Other(format!("重复的隔离日志 id：{id}")));
        }
        if let Some((_, journal)) = journals.iter().find(|(_, journal)| journal.id == *id) {
            selected.push(journal.clone());
        } else {
            initial_conflicts.push(SlimPlanConflict {
                path: id.clone(),
                code: "journal_missing".into(),
                message: "隔离日志不存在，可能已回滚或已被清理".into(),
            });
        }
    }
    selected.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(BuiltPurgePlan {
        public: build_from_journals(paths, selected, initial_conflicts),
    })
}

fn progress(
    job: &SlimJob,
    stage: &str,
    total: usize,
    done: usize,
    moved: usize,
    current: Option<String>,
) {
    job.operation_progress(stage, total, done, moved, current);
}

fn finish_purge_entries(
    paths: &SlimPaths,
    journal: &mut SlimJournal,
    job: &SlimJob,
    done: &mut usize,
    moved: &mut usize,
    total: usize,
) -> Result<()> {
    for entry in &mut journal.entries {
        progress(
            job,
            "purge",
            total,
            *done,
            *moved,
            Some(entry.quarantine_path.clone()),
        );
        if entry.state == "purged" {
            if fs::symlink_metadata(Path::new(&entry.quarantine_path)).is_ok() {
                return Err(Error::Other(format!(
                    "日志已标记清空但隔离文件仍存在：{}",
                    entry.quarantine_path
                )));
            }
            *done = (*done).saturating_add(1);
            continue;
        }
        let path = Path::new(&entry.quarantine_path);
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(Error::Other(format!(
                        "隔离路径不是普通文件：{}",
                        path.display()
                    )));
                }
                if metadata.len() != entry.size {
                    return Err(Error::Other(format!(
                        "隔离文件大小已变化：{}（{} != {}）",
                        path.display(),
                        metadata.len(),
                        entry.size
                    )));
                }
                verify_quarantine_inside_root(paths, path)?;
                match fs::remove_file(path) {
                    Ok(()) => sync_parent_dir(path),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(Error::Other(format!(
                            "永久删除隔离文件失败 {}：{error}",
                            path.display()
                        )));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A crash may have unlinked the file before the journal was
                // checkpointed; the entry is permanently gone either way.
            }
            Err(error) => {
                return Err(Error::Other(format!(
                    "无法读取隔离文件 {}：{error}",
                    path.display()
                )));
            }
        }
        entry.state = "purged".into();
        *done = (*done).saturating_add(1);
        *moved = (*moved).saturating_add(1);
        progress(
            job,
            "purge",
            total,
            *done,
            *moved,
            Some(entry.quarantine_path.clone()),
        );
    }
    Ok(())
}

fn remove_empty_operation_dir(paths: &SlimPaths, journal: &SlimJournal) {
    let Some(parent) = journal
        .entries
        .first()
        .and_then(|entry| Path::new(&entry.quarantine_path).parent())
    else {
        return;
    };
    let Ok(root) = canonical_quarantine_root(paths) else {
        return;
    };
    let Ok(canonical_parent) = fs::canonicalize(parent) else {
        return;
    };
    if canonical_parent != root && canonical_parent.starts_with(&root) {
        let _ = fs::remove_dir(parent);
    }
}

fn finish_purge_journal(
    paths: &SlimPaths,
    journal: &mut SlimJournal,
    job: &SlimJob,
    done: &mut usize,
    moved: &mut usize,
    total: usize,
) -> Result<()> {
    match finish_purge_entries(paths, journal, job, done, moved, total) {
        Ok(()) => {
            journal.state = "purged".into();
            journal.phase = Some("purged".into());
            journal.error = None;
            journal.updated_at = now_secs();
            write_journal(&paths.journal_dir, journal)?;
            remove_empty_operation_dir(paths, journal);
            prune_journals(&paths.journal_dir);
            Ok(())
        }
        Err(error) => {
            journal.error = Some(error.to_string());
            journal.phase = Some("purge_error".into());
            journal.state = "purging".into();
            journal.updated_at = now_secs();
            let _ = write_journal(&paths.journal_dir, journal);
            Err(error)
        }
    }
}

pub(crate) fn run_purge(
    paths: &SlimPaths,
    plan: &BuiltPurgePlan,
    token: &str,
    job: &SlimJob,
) -> Result<()> {
    if plan.public.token != token {
        return Err(Error::Other("清空计划 token 无效或已过期".into()));
    }
    if plan.public.ids.is_empty() || plan.public.entries.is_empty() {
        return Err(Error::Other("清空计划没有可删除的隔离文件".into()));
    }
    let journals = scan_journals(&paths.journal_dir);
    let mut fresh = Vec::with_capacity(plan.public.ids.len());
    for id in &plan.public.ids {
        let Some((_, journal)) = journals.iter().find(|(_, journal)| journal.id == *id) else {
            return Err(Error::Other(format!(
                "隔离日志已不存在：{id}，请重新生成清空计划"
            )));
        };
        fresh.push(journal.clone());
    }
    let fresh_token = purge_token(&fresh);
    if fresh_token != plan.public.token {
        return Err(Error::Other("隔离日志已变化，请重新生成清空计划".into()));
    }
    if fresh.iter().any(|journal| journal.state != "applied") {
        return Err(Error::Other(
            "隔离日志状态已变化，请重新生成清空计划".into(),
        ));
    }
    if fresh.iter().any(|journal| journal.entries.is_empty()) {
        return Err(Error::Other("隔离日志没有可清空的条目".into()));
    }

    let total_files: usize = fresh.iter().map(|journal| journal.entries.len()).sum();
    let mut total_bytes = 0u64;
    let mut seen_paths = HashSet::new();
    for journal in &fresh {
        for entry in &journal.entries {
            if !seen_paths.insert(entry.quarantine_path.as_str()) {
                return Err(Error::Other(format!(
                    "清空计划包含重复隔离路径：{}",
                    entry.quarantine_path
                )));
            }
            validate_quarantine_file(paths, entry).map_err(|error| {
                Error::Other(format!(
                    "隔离文件校验失败（{}）：{}",
                    entry.quarantine_path, error.message
                ))
            })?;
            total_bytes = total_bytes.saturating_add(entry.size);
        }
    }
    if plan.public.summary.files != total_files || plan.public.summary.bytes != total_bytes {
        return Err(Error::Other(
            "清空计划与当前隔离文件不一致，请重新生成清空计划".into(),
        ));
    }

    job.begin_operation("purge", total_files, total_bytes);
    let mut done = 0usize;
    let mut moved = 0usize;
    for mut journal in fresh {
        journal.state = "purging".into();
        journal.phase = Some("purging".into());
        journal.error = None;
        journal.updated_at = now_secs();
        write_journal(&paths.journal_dir, &journal)?;
        finish_purge_journal(paths, &mut journal, job, &mut done, &mut moved, total_files)?;
    }
    progress(job, "purged", total_files, done, moved, None);
    Ok(())
}

/// Startup recovery for a `purging` journal: verify any remaining quarantine
/// files, finish permanent deletion and mark the journal `purged`. Missing
/// files are accepted as already deleted; modified/unreadable files abort and
/// keep the journal in `purging` with an error instead of deleting them.
pub(crate) fn resume_purge(
    paths: &SlimPaths,
    journal: &mut SlimJournal,
    job: &SlimJob,
) -> Result<()> {
    let validation: Result<()> = (|| {
        let mut seen_paths = HashSet::new();
        for entry in &journal.entries {
            if !seen_paths.insert(entry.quarantine_path.as_str()) {
                return Err(Error::Other(format!(
                    "隔离日志包含重复隔离路径：{}",
                    entry.quarantine_path
                )));
            }
            let path = Path::new(&entry.quarantine_path);
            match fs::symlink_metadata(path) {
                Ok(_) => {
                    if entry.state == "purged" {
                        return Err(Error::Other(format!(
                            "日志已标记清空但隔离文件仍存在：{}",
                            entry.quarantine_path
                        )));
                    }
                    validate_quarantine_file(paths, entry).map_err(|error| {
                        Error::Other(format!(
                            "恢复清空失败（{}）：{}",
                            entry.quarantine_path, error.message
                        ))
                    })?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(Error::Other(format!(
                        "无法读取隔离文件 {}：{error}",
                        entry.quarantine_path
                    )));
                }
            }
        }
        Ok(())
    })();
    if let Err(error) = validation {
        journal.error = Some(error.to_string());
        journal.phase = Some("purge_error".into());
        journal.state = "purging".into();
        journal.updated_at = now_secs();
        let _ = write_journal(&paths.journal_dir, journal);
        return Err(error);
    }
    let total = journal.entries.len();
    let mut done = 0usize;
    let mut moved = 0usize;
    job.operation_progress("purge", total, 0, 0, None);
    finish_purge_journal(paths, journal, job, &mut done, &mut moved, total)
}
