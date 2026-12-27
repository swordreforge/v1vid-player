//! Organizer apply path: journal checkpoints, album-tag writes and batch execution.

use super::*;

#[derive(Clone)]
pub(super) struct TagApplyTask {
    index: usize,
    path: PathBuf,
    format: String,
    old_album: Option<String>,
    new_album: String,
    before_hash: String,
}

pub(super) fn apply_one_tag(journal_id: &str, task: &TagApplyTask) -> Result<(String, String)> {
    let path = &task.path;
    if !path.is_file() {
        return Err(Error::Other(format!(
            "写入专辑标签失败（{}）：目标音频文件不存在",
            path.display()
        )));
    }
    let current_hash = crate::metadata::util::hash_file(path).map_err(|error| {
        Error::Other(format!(
            "计算标签写入前哈希失败（{}）：{error}",
            path.display()
        ))
    })?;
    if !task.before_hash.is_empty() && current_hash != task.before_hash {
        return Err(Error::Other(format!(
            "写入专辑标签前校验失败（{}）：当前哈希 {current_hash} 与计划 {} 不一致",
            path.display(),
            task.before_hash
        )));
    }
    let proof = crate::metadata::probe::probe_file(path).map_err(|error| {
        Error::Other(format!(
            "读取待写专辑标签失败（{}）：{error}",
            path.display()
        ))
    })?;
    if proof.tags.album.as_deref() != task.old_album.as_deref() {
        return Err(Error::Other(format!(
            "写入专辑标签前检查失败（{}）：当前 Album {:?} 与计划旧值 {:?} 不一致",
            path.display(),
            proof.tags.album,
            task.old_album
        )));
    }
    let temp = tag_temp_path(path, journal_id, task.index);
    let prepared = match crate::metadata::write::rewrite_album_tag(
        path,
        &temp,
        &task.format,
        Some(&task.new_album),
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(Error::Other(format!(
                "写入专辑标签失败（{}，目标“{}”）：{error}",
                path.display(),
                task.new_album
            )));
        }
    };
    if let Err(error) = crate::metadata::util::replace_file(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(Error::Other(format!(
            "替换音频标签文件失败（{}）：{error}",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        let _ = crate::metadata::util::fsync_dir(parent);
    }
    let after = crate::metadata::probe::probe_file(path).map_err(|error| {
        Error::Other(format!(
            "写后读回专辑标签失败（{}）：{error}",
            path.display()
        ))
    })?;
    if after.tags.album.as_deref() != Some(task.new_album.as_str()) {
        return Err(Error::Other(format!(
            "写后读回专辑标签不一致（{}）：当前 {:?}，期望 {:?}",
            path.display(),
            after.tags.album,
            Some(&task.new_album)
        )));
    }
    Ok((current_hash, prepared.hash))
}

pub(super) fn apply_tags(saved: &mut OrganizeJournal, journal_dir: &Path) -> Result<()> {
    let tasks: Vec<TagApplyTask> = saved
        .tags
        .iter()
        .enumerate()
        .filter(|(_, tag)| tag.state == "planned")
        .map(|(index, tag)| TagApplyTask {
            index,
            path: PathBuf::from(&tag.path),
            format: tag.format.clone(),
            old_album: tag.old_album.clone(),
            new_album: tag.new_album.clone(),
            before_hash: tag.before_hash.clone(),
        })
        .collect();
    if tasks.is_empty() {
        return Ok(());
    }
    // Tag rewrites copy and re-hash whole audio files. Run a bounded number
    // in parallel like the planning probes, then checkpoint the journal once
    // for the batch.
    let journal_id = saved.id.clone();
    let results = parallel_map_with(&tasks, 8, |task| apply_one_tag(&journal_id, task));
    let mut first_error: Option<Error> = None;
    for (task, result) in tasks.iter().zip(results) {
        match result {
            Ok((before_hash, after_hash)) => {
                saved.tags[task.index].before_hash = before_hash;
                saved.tags[task.index].after_hash = Some(after_hash);
                saved.tags[task.index].state = "written".into();
                saved.tags[task.index].error = None;
            }
            Err(error) => {
                saved.tags[task.index].error = Some(error.to_string());
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    saved.updated_at = now_secs();
    write_journal(journal_dir, saved)?;
    Ok(())
}

pub(super) fn run_apply(
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    journal: &OrganizeJournal,
) -> Result<()> {
    let mut saved = journal.clone();
    let job = None::<&OrganizeJob>;

    if let Some(player) = player
        && player.state().status != PlaybackStatus::Stopped
    {
        let error = Error::Other("请先停止移动播放中的文件".into());
        saved.error = Some(error.to_string());
        let _ = write_journal(journal_dir, &saved);
        return Err(error);
    }

    // Stage 1: move physical files (audio + companions).
    let mut done = 0usize;
    for file in &journal.files {
        note_progress(job, Some(file.source.clone()), done, done);
        let file_result = if file.copy {
            copy_file(Path::new(&file.source), Path::new(&file.target))
        } else {
            move_file(Path::new(&file.source), Path::new(&file.target))
        };
        if let Err(error) = file_result {
            let restore = restore_files_and_tags(&mut saved, job);
            saved.updated_at = now_secs();
            saved.error = Some(error.to_string());
            if let Ok((_, warnings)) = &restore {
                saved.warnings.extend(warnings.iter().cloned());
                saved.state = "rolled_back".into();
            }
            let _ = write_journal(journal_dir, &saved);
            return match restore {
                Ok(_) => Err(error),
                Err(restore_error) => Err(Error::Other(format!(
                    "{error}; 恢复文件失败：{restore_error}"
                ))),
            };
        }
        done += 1;
        note_progress(job, Some(file.target.clone()), done, done);
    }
    note_progress(job, None, journal.files.len(), done);

    saved.phase = Some("files_moved".into());
    for file in &mut saved.files {
        file.state = "moved".into();
    }
    saved.updated_at = now_secs();
    if let Err(error) = write_journal(journal_dir, &saved) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件失败：{restore_error}"
            ))),
        };
    }

    // Stage 1a: apply album-reference manifest rewrites after files (and
    // moved album directories carrying manifests) are in place.
    if let Err(error) = apply_manifests(&mut saved, journal_dir) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.updated_at = now_secs();
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件/清单失败：{restore_error}"
            ))),
        };
    }

    // Stage 1b: write the real embedded Album tag `(Instrumental)` for
    // instrumental splits/renames. Runs after the move so the target path is
    // authoritative and before the DB transaction so tag failure can roll
    // back both files and journal state cleanly.
    if let Err(error) = apply_tags(&mut saved, journal_dir) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.updated_at = now_secs();
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件/标签失败：{restore_error}"
            ))),
        };
    }
    let tag_paths: Vec<String> = saved.tags.iter().map(|tag| tag.path.clone()).collect();
    let _ = db.delete_organize_probe_cache_paths(&tag_paths);
    saved.phase = Some("tags_written".into());
    saved.updated_at = now_secs();
    if let Err(error) = write_journal(journal_dir, &saved) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件/标签失败：{restore_error}"
            ))),
        };
    }

    // Stage 2: update all DB path references atomically.
    match db_apply_journal(db, journal) {
        Ok(warnings) => {
            for warning in &warnings {
                tracing::warn!("organize apply {}: {warning}", journal.id);
            }
            saved.warnings.extend(warnings);
            saved.phase = Some("db_applied".into());
            saved.updated_at = now_secs();
            write_journal(journal_dir, &saved)?;
        }
        Err(error) => {
            let restore = restore_files_and_tags(&mut saved, job);
            saved.updated_at = now_secs();
            saved.error = Some(error.to_string());
            if let Ok((_, warnings)) = &restore {
                saved.warnings.extend(warnings.iter().cloned());
                saved.state = "rolled_back".into();
            }
            let _ = write_journal(journal_dir, &saved);
            return match restore {
                Ok(_) => Err(error),
                Err(restore_error) => Err(Error::Other(format!(
                    "{error}; 恢复文件失败：{restore_error}"
                ))),
            };
        }
    }

    // Stage 3: rewrite the stopped player's queue/current track paths.
    let player_result = match player {
        Some(player) => rewrite_player_paths(player, journal, false),
        None => Ok(0),
    };
    if let Err(error) = player_result {
        let db_restore = db_restore_journal(db, journal).map(|_| ());
        let tag_restore = restore_tags(&mut saved, job);
        let file_restore = restore_files(&saved, job);
        saved.updated_at = now_secs();
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &file_restore {
            saved.warnings.extend(warnings.iter().cloned());
        }
        if db_restore.is_ok() && tag_restore.is_ok() && file_restore.is_ok() {
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        if let Err(restore_error) = db_restore {
            return Err(Error::Other(format!(
                "{error}; 恢复数据库失败：{restore_error}"
            )));
        }
        if let Err(restore_error) = tag_restore {
            return Err(Error::Other(format!(
                "{error}; 恢复标签失败：{restore_error}"
            )));
        }
        return match file_restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件失败：{restore_error}"
            ))),
        };
    }
    saved.phase = Some("player_synced".into());
    saved.updated_at = now_secs();
    write_journal(journal_dir, &saved)?;

    for directory in &journal.cleanup_dirs {
        let path = Path::new(directory);
        if path.is_dir() && !remove_empty_dir_tree(path) && path.is_dir() {
            saved
                .warnings
                .push(format!("源目录未清空，已保留：{}", path.display()));
        }
    }

    saved.state = "applied".into();
    saved.phase = Some("applied".into());
    saved.updated_at = now_secs();
    saved.error = None;
    write_journal(journal_dir, &saved)?;
    Ok(())
}

pub(super) fn run_apply_batches(
    job: &Arc<OrganizeJob>,
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    journals: &[OrganizeJournal],
) -> Result<()> {
    for journal in journals {
        if let Err(error) = run_apply(db, player, journal_dir, journal) {
            let mut rollback_errors = Vec::new();
            for candidate in journals.iter().rev() {
                let path = journal_path(journal_dir, &candidate.id);
                let Ok(current) = load_journal(&path) else {
                    continue;
                };
                if matches!(
                    current.state.as_str(),
                    "applied" | "applying" | "rolling_back"
                ) && let Err(rollback_error) =
                    run_rollback(db, player, &path, &current, Some(job))
                {
                    rollback_errors.push(format!("{}: {rollback_error}", candidate.id));
                }
            }
            if rollback_errors.is_empty() {
                return Err(error);
            }
            return Err(Error::Other(format!(
                "{error}；回滚批次失败：{}",
                rollback_errors.join("；")
            )));
        }
    }
    Ok(())
}
