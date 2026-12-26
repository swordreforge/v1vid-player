//! Metadata rollback execution and conflict checks.

use super::*;

pub(super) fn rollback_journal(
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

pub(super) fn journal_paths(journal: &MetadataJournal) -> HashSet<&str> {
    journal
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect()
}

pub(super) fn newer_overlapping<'a>(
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
