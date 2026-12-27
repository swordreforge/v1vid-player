//! Organizer rollback: reverse file moves, tags and cleanup.

use super::*;

pub(super) fn restore_files(
    journal: &OrganizeJournal,
    job: Option<&OrganizeJob>,
) -> Result<(usize, Vec<String>)> {
    let mut restored = 0usize;
    let mut warnings = Vec::new();
    let total = journal.files.len();
    for (index, file) in journal.files.iter().rev().enumerate() {
        let source = Path::new(&file.source);
        let target = Path::new(&file.target);
        let source_exists = path_exists(source);
        let target_exists = path_exists(target);
        note_progress(job, Some(file.target.clone()), index, restored);
        if file.copy {
            if target_exists {
                if target.is_dir() {
                    return Err(Error::Other(format!(
                        "回滚失败：共享封面目标不是文件：{}",
                        target.display()
                    )));
                }
                let matches = match &file.content_hash {
                    Some(expected) => file_content_hash(target).is_ok_and(|hash| hash == *expected),
                    None if source_exists => files_identical(source, target).unwrap_or(false),
                    None => false,
                };
                if matches {
                    remove_path(target)?;
                    sync_parent_dir(target);
                    restored += 1;
                } else {
                    warnings.push(format!(
                        "回滚：共享封面副本已被修改，保留：{}",
                        target.display()
                    ));
                }
            } else if !source_exists {
                warnings.push(format!("回滚：共享封面副本已丢失：{}", target.display()));
            }
            note_progress(job, Some(file.target.clone()), index + 1, restored);
            continue;
        }
        if target_exists && !source_exists {
            move_file(target, source)?;
            restored += 1;
        } else if source_exists && !target_exists {
            // Already restored (for example retrying after a partial failure).
        } else if source_exists && target_exists {
            if paths_identical(source, target)? {
                // Cross-device move interrupted after the target was complete.
                // The source is the original, so removing the duplicate target
                // restores the pre-apply state without touching the source.
                remove_path(target)?;
                sync_parent_dir(target);
                restored += 1;
            } else {
                return Err(Error::Other(format!(
                    "回滚冲突：源和目标同时存在且内容不同：{} / {}",
                    source.display(),
                    target.display()
                )));
            }
        } else {
            return Err(Error::Other(format!(
                "回滚失败：文件缺失：{} / {}",
                source.display(),
                target.display()
            )));
        }
        note_progress(job, Some(file.target.clone()), index + 1, restored);
    }
    note_progress(job, None, total, restored);
    Ok((restored, warnings))
}

pub(super) fn restore_tags(
    journal: &mut OrganizeJournal,
    _job: Option<&OrganizeJob>,
) -> Result<(usize, Vec<String>)> {
    let mut restored = 0usize;
    let warnings = Vec::new();
    let journal_id = journal.id.clone();
    for index in (0..journal.tags.len()).rev() {
        let tag = journal.tags[index].clone();
        if tag.state == "restored" {
            continue;
        }
        let target = PathBuf::from(&tag.path);
        let source = PathBuf::from(&tag.source_path);
        let path = if target.is_file() {
            target
        } else if source.is_file() {
            source
        } else {
            return Err(Error::Other(format!(
                "回滚专辑标签失败（{}）：目标与源文件都不存在",
                tag.path
            )));
        };
        let proof = crate::metadata::probe::probe_file(&path).map_err(|error| {
            Error::Other(format!(
                "回滚读取专辑标签失败（{}）：{error}",
                path.display()
            ))
        })?;
        let current_album = proof.tags.album.clone();
        if current_album.as_deref() == tag.old_album.as_deref() {
            journal.tags[index].state = "restored".into();
            restored += 1;
            continue;
        }
        let current_hash = crate::metadata::util::hash_file(&path).ok();
        let safe_to_revert = if tag.state == "written" {
            tag.after_hash
                .as_deref()
                .is_some_and(|after| current_hash.as_deref() == Some(after))
        } else {
            // Crashed after replacing the file but before the journal checkpoint:
            // no after_hash was persisted, so require changed hash + new album.
            current_hash.as_deref() != Some(tag.before_hash.as_str())
                && current_album.as_deref() == Some(tag.new_album.as_str())
        };
        if !safe_to_revert {
            return Err(Error::Other(format!(
                "回滚专辑标签冲突（{}）：当前 Album {:?} / 哈希 {:?} 不是本次写入后的状态，保留当前文件",
                path.display(),
                current_album,
                current_hash
            )));
        }
        let temp = tag_temp_path(&path, &journal_id, index);
        let prepared = match crate::metadata::write::rewrite_album_tag(
            &path,
            &temp,
            &tag.format,
            tag.old_album.as_deref(),
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(Error::Other(format!(
                    "回滚重写专辑标签失败（{}，恢复为 {:?}）：{error}",
                    path.display(),
                    tag.old_album
                )));
            }
        };
        if let Err(error) = crate::metadata::util::replace_file(&temp, &path) {
            let _ = fs::remove_file(&temp);
            return Err(Error::Other(format!(
                "回滚替换音频标签文件失败（{}）：{error}",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            let _ = crate::metadata::util::fsync_dir(parent);
        }
        let after = crate::metadata::probe::probe_file(&path).map_err(|error| {
            Error::Other(format!(
                "回滚后读回专辑标签失败（{}）：{error}",
                path.display()
            ))
        })?;
        if after.tags.album.as_deref() != tag.old_album.as_deref() {
            return Err(Error::Other(format!(
                "回滚后专辑标签校验失败（{}）：当前 {:?}，期望 {:?}",
                path.display(),
                after.tags.album,
                tag.old_album
            )));
        }
        let _ = prepared;
        journal.tags[index].state = "restored".into();
        journal.tags[index].error = None;
        restored += 1;
    }
    Ok((restored, warnings))
}

pub(super) fn restore_files_and_tags(
    journal: &mut OrganizeJournal,
    job: Option<&OrganizeJob>,
) -> Result<(usize, Vec<String>)> {
    let (_, mut warnings) = restore_tags(journal, job)?;
    let (restored, file_warnings) = restore_files(journal, job)?;
    warnings.extend(file_warnings);
    restore_manifests(journal)?;
    for directory in &journal.rollback_cleanup_dirs {
        let path = Path::new(directory);
        if path.is_dir() {
            let _ = remove_empty_dir_tree(path);
        }
    }
    Ok((restored, warnings))
}

pub(super) fn run_rollback(
    db: &Db,
    player: Option<&Player>,
    journal_path: &Path,
    journal: &OrganizeJournal,
    job: Option<&OrganizeJob>,
) -> Result<()> {
    let mut saved = journal.clone();
    let result = (|| -> Result<()> {
        if let Some(player) = player
            && player.state().status != PlaybackStatus::Stopped
        {
            return Err(Error::Other("请先停止播放再回滚文件移动".into()));
        }

        // Reverse order: revert embedded album tags while files are at their
        // target paths, move files back, then revert DB references and the
        // stopped queue. Every step is idempotent for interrupted rollbacks.
        let (_, mut warnings) = restore_tags(&mut saved, job)?;
        let tag_paths: Vec<String> = saved.tags.iter().map(|tag| tag.path.clone()).collect();
        let _ = db.delete_organize_probe_cache_paths(&tag_paths);
        let (_, file_warnings) = restore_files(&saved, job)?;
        warnings.extend(file_warnings);
        restore_manifests(&mut saved)?;
        warnings.extend(db_restore_journal(db, &saved)?);
        saved.warnings = warnings;
        if let Some(player) = player {
            rewrite_player_paths(player, journal, true)?;
        }
        for directory in &journal.rollback_cleanup_dirs {
            let path = Path::new(directory);
            if path.is_dir() {
                let _ = remove_empty_dir_tree(path);
            }
        }
        for warning in &saved.warnings {
            tracing::warn!("organize rollback {}: {warning}", journal.id);
        }
        Ok(())
    })();

    saved.updated_at = now_secs();
    match result {
        Ok(()) => {
            saved.state = "rolled_back".into();
            saved.phase = Some("rolled_back".into());
            saved.error = None;
            write_journal(
                journal_path.parent().unwrap_or_else(|| Path::new(".")),
                &saved,
            )?;
            Ok(())
        }
        Err(error) => {
            saved.error = Some(error.to_string());
            let _ = write_journal(
                journal_path.parent().unwrap_or_else(|| Path::new(".")),
                &saved,
            );
            Err(error)
        }
    }
}
