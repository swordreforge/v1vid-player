//! Metadata apply execution, rescans and failure reporting.

use super::*;

pub(super) fn rescan_for_files(
    db: &Db,
    journal: &MetadataJournal,
    scan_options: ScanOptions,
) -> Result<()> {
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

pub(super) fn record_file_failure(journal: &mut MetadataJournal, index: usize, message: String) {
    journal.files[index].state = "failed".into();
    journal.files[index].error = Some(message.clone());
    journal.files[index].warnings.push(message);
}

pub(super) fn apply_failure_details(journal: &MetadataJournal) -> Vec<String> {
    journal
        .files
        .iter()
        .filter_map(|file| file.error.clone())
        .collect()
}

pub(super) fn apply_failure_summary(
    journal: &MetadataJournal,
    extra_warning: Option<&str>,
) -> Option<String> {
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

pub(super) fn apply_journal(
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
