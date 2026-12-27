//! Quarantine moves, apply, rollback and crash recovery for library slimming.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::db::Db;
use crate::db::slim::{SlimPlaylistChange, SlimVocalSnapshot};
use crate::error::{Error, Result};
use crate::model::{PlaybackStatus, Track};
use crate::player::Player;

use super::SlimPaths;
use super::hash::sha256_file;
use super::job::SlimJob;
use super::journal::{
    self, SlimJournal, SlimJournalEntry, is_rollback_recoverable, now_secs, prune_journals,
    scan_journals, write_journal,
};
use super::plan::{BuiltSlimPlan, validate_revalidated_plan};
use super::purge;

fn cancelled() -> Error {
    Error::Other("曲库瘦身操作已取消".into())
}

fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(directory) = File::open(parent)
    {
        let _ = directory.sync_all();
    }
}

fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = path.to_path_buf();
    loop {
        if fs::symlink_metadata(&current).is_ok() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

#[cfg(target_os = "linux")]
fn available_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let ancestor = nearest_existing_ancestor(path)?;
    let text = CString::new(ancestor.as_os_str().as_bytes()).ok()?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(text.as_ptr(), &mut stats) };
    (result == 0).then_some(stats.f_bavail.saturating_mul(stats.f_frsize))
}

#[cfg(windows)]
fn available_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let ancestor = nearest_existing_ancestor(path)?;
    let wide: Vec<u16> = ancestor
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None).ok()?;
    }
    Some(free)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn available_space(_path: &Path) -> Option<u64> {
    None
}

fn path_hash(path: &Path) -> Result<String> {
    let cancel = || false;
    sha256_file(path, &cancel)?
        .ok_or_else(|| Error::Other(format!("读取文件哈希被取消：{}", path.display())))
}

fn verify_unchanged(
    path: &Path,
    expected_size: u64,
    expected_hash: &str,
    label: &str,
) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| Error::Other(format!("{label}不可读 {}：{error}", path.display())))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(Error::Other(format!(
            "{label}不是普通文件：{}",
            path.display()
        )));
    }
    if metadata.len() != expected_size {
        return Err(Error::Other(format!(
            "{label}大小在计划后变化：{}（{} != {}）",
            path.display(),
            metadata.len(),
            expected_size
        )));
    }
    let current = path_hash(path)?;
    if current != expected_hash {
        return Err(Error::Other(format!(
            "{label}内容在计划后发生变化：{}",
            path.display()
        )));
    }
    Ok(())
}

fn copy_file_cancellable(
    source: &Path,
    target: &Path,
    expected_hash: &str,
    cancel: &dyn Fn() -> bool,
) -> Result<()> {
    let mut input = File::open(source)
        .map_err(|error| Error::Other(format!("打开源文件失败 {}：{error}", source.display())))?;
    let metadata = input.metadata()?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| Error::Other(format!("创建目标文件失败 {}：{error}", target.display())))?;
    let mut buffer = [0u8; 128 * 1024];
    let mut copied = 0u64;
    loop {
        if cancel() {
            drop(output);
            let _ = fs::remove_file(target);
            return Err(cancelled());
        }
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        copied = copied.saturating_add(read as u64);
    }
    output.sync_all()?;
    if copied != metadata.len() {
        drop(output);
        let _ = fs::remove_file(target);
        return Err(Error::Other(format!(
            "复制字节数不一致：{} -> {}（{copied} != {}）",
            source.display(),
            target.display(),
            metadata.len()
        )));
    }
    let _ = fs::set_permissions(target, metadata.permissions());
    if let Ok(modified) = metadata.modified() {
        let _ = output.set_modified(modified);
    }
    drop(output);
    let actual = path_hash(target)?;
    if actual != expected_hash {
        let _ = fs::remove_file(target);
        return Err(Error::Other(format!(
            "复制后哈希校验失败：{}",
            target.display()
        )));
    }
    Ok(())
}

fn move_to_quarantine(
    source: &Path,
    target: &Path,
    expected_hash: &str,
    expected_size: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<()> {
    if fs::symlink_metadata(target).is_ok() {
        return Err(Error::Other(format!(
            "隔离目标已存在，拒绝覆盖：{}",
            target.display()
        )));
    }
    verify_unchanged(source, expected_size, expected_hash, "待移出文件")?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            Error::Other(format!("创建隔离目录失败 {}：{error}", parent.display()))
        })?;
    }
    match fs::rename(source, target) {
        Ok(()) => {
            sync_parent_dir(source);
            sync_parent_dir(target);
            Ok(())
        }
        Err(rename_error) => {
            if fs::symlink_metadata(source).is_err() {
                return Err(Error::Other(format!(
                    "移动文件失败（源已不存在）{} -> {}：{rename_error}",
                    source.display(),
                    target.display()
                )));
            }
            if let Some(free) = available_space(target.parent().unwrap_or(target))
                && free < expected_size
            {
                return Err(Error::Other(format!(
                    "隔离空间不足：需要 {expected_size} 字节，可用 {free} 字节"
                )));
            }
            let temp = target.with_extension(format!(
                "{}.slim-tmp-{}",
                target
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("file"),
                std::process::id()
            ));
            let _ = fs::remove_file(&temp);
            if let Err(error) = copy_file_cancellable(source, &temp, expected_hash, cancel) {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
            if let Err(error) = fs::rename(&temp, target) {
                let _ = fs::remove_file(&temp);
                return Err(Error::Other(format!(
                    "放置隔离文件失败 {}：{error}",
                    target.display()
                )));
            }
            sync_parent_dir(target);
            if let Err(error) = fs::remove_file(source) {
                let _ = fs::remove_file(target);
                return Err(Error::Other(format!(
                    "删除已复制源文件失败 {}：{error}",
                    source.display()
                )));
            }
            sync_parent_dir(source);
            Ok(())
        }
    }
}

/// Restores one quarantined file to its original path. Returns `true` if a
/// move/removal happened, `false` if the original was already restored.
fn restore_from_quarantine(
    original: &Path,
    quarantine: &Path,
    expected_hash: &str,
    expected_size: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<bool> {
    let quarantine_exists = match fs::symlink_metadata(quarantine) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(Error::Other(format!(
                    "隔离文件不是普通文件：{}",
                    quarantine.display()
                )));
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(Error::Other(format!(
                "无法读取隔离文件 {}：{error}",
                quarantine.display()
            )));
        }
    };
    let original_exists = fs::symlink_metadata(original).is_ok();

    if !quarantine_exists {
        if original_exists {
            verify_unchanged(original, expected_size, expected_hash, "原路径文件")?;
            return Ok(false);
        }
        return Err(Error::Other(format!(
            "回滚失败：隔离文件与原路径文件都缺失：{}",
            original.display()
        )));
    }

    verify_unchanged(quarantine, expected_size, expected_hash, "隔离文件")?;
    if original_exists {
        let original_metadata = fs::symlink_metadata(original).map_err(|error| {
            Error::Other(format!(
                "读取原路径状态失败 {}：{error}",
                original.display()
            ))
        })?;
        if original_metadata.file_type().is_symlink() || !original_metadata.is_file() {
            return Err(Error::Other(format!(
                "回滚冲突：原路径被非普通文件占用：{}",
                original.display()
            )));
        }
        if original_metadata.len() == expected_size && path_hash(original)? == expected_hash {
            // Source side was never deleted (interrupted cross-device move);
            // discard the verified quarantine copy.
            fs::remove_file(quarantine).map_err(|error| {
                Error::Other(format!(
                    "回滚清理重复隔离副本失败 {}：{error}",
                    quarantine.display()
                ))
            })?;
            sync_parent_dir(quarantine);
            return Ok(true);
        }
        return Err(Error::Other(format!(
            "回滚冲突：原路径已有不同文件，保留隔离文件：{}",
            original.display()
        )));
    }

    if let Some(parent) = original.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            Error::Other(format!("恢复原目录失败 {}：{error}", parent.display()))
        })?;
    }
    match fs::rename(quarantine, original) {
        Ok(()) => {
            sync_parent_dir(original);
            sync_parent_dir(quarantine);
            Ok(true)
        }
        Err(_rename_error) => {
            if let Some(free) = available_space(original.parent().unwrap_or(original))
                && free < expected_size
            {
                return Err(Error::Other(format!(
                    "恢复空间不足：需要 {expected_size} 字节，可用 {free} 字节"
                )));
            }
            let temp = original.with_extension(format!(
                "{}.slim-restore-{}",
                original
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("file"),
                std::process::id()
            ));
            let _ = fs::remove_file(&temp);
            if let Err(error) = copy_file_cancellable(quarantine, &temp, expected_hash, cancel) {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
            if let Err(error) = fs::rename(&temp, original) {
                let _ = fs::remove_file(&temp);
                return Err(Error::Other(format!(
                    "恢复原文件失败（移动重命名）：{}：{error}；隔离文件仍在 {}",
                    original.display(),
                    quarantine.display()
                )));
            }
            sync_parent_dir(original);
            if let Err(error) = fs::remove_file(quarantine) {
                return Err(Error::Other(format!(
                    "恢复后删除隔离副本失败：{}：{error}",
                    quarantine.display()
                )));
            }
            sync_parent_dir(quarantine);
            Ok(true)
        }
    }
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

fn apply_failure_rollback(
    paths: &SlimPaths,
    db: &Db,
    player: Option<&Player>,
    mut journal: SlimJournal,
    job: &SlimJob,
    original_error: Error,
) -> Error {
    journal.error = Some(original_error.to_string());
    match rollback_journal(paths, db, player, &mut journal, job) {
        Ok(()) => original_error,
        Err(rollback_error) => {
            Error::Other(format!("{original_error}; 回滚失败：{rollback_error}"))
        }
    }
}

pub(crate) fn run_apply(
    paths: &SlimPaths,
    db: &Db,
    player: Option<&Player>,
    roots: &[PathBuf],
    plan: BuiltSlimPlan,
    token: &str,
    job: &SlimJob,
) -> Result<()> {
    if let Some(player) = player
        && player.state().status != PlaybackStatus::Stopped
    {
        return Err(Error::Other("请先停止播放再移出文件".into()));
    }
    if plan.public.token != token {
        return Err(Error::Other("瘦身计划 token 无效或已过期".into()));
    }
    validate_revalidated_plan(&plan, paths, roots, db.library_revision()).map_err(Error::Other)?;

    let cancel = || job.is_cancelled();
    let total = plan.entries.len();
    let total_bytes: u64 = plan.entries.iter().map(|entry| entry.size).sum();
    job.begin_operation("apply", total, total_bytes);

    // Validate every selected file and keeper before touching the filesystem.
    let mut removal_set: HashSet<&str> = HashSet::new();
    for entry in &plan.entries {
        if !removal_set.insert(entry.remove.as_str()) {
            return Err(Error::Other(format!(
                "计划包含重复移出路径：{}",
                entry.remove
            )));
        }
    }
    for entry in &plan.entries {
        if removal_set.contains(entry.keeper.as_str()) {
            return Err(Error::Other(format!(
                "保留项同时被选择移出：{}",
                entry.keeper
            )));
        }
        if cancel() {
            return Err(cancelled());
        }
        verify_unchanged(
            Path::new(&entry.remove),
            entry.size,
            &entry.remove_hash,
            "待移出文件",
        )?;
        verify_unchanged(
            Path::new(&entry.keeper),
            entry.keeper_size,
            &entry.keeper_hash,
            "保留文件",
        )?;
        if Path::new(&entry.quarantine_path).exists() {
            return Err(Error::Other(format!(
                "隔离目标已存在：{}",
                entry.quarantine_path
            )));
        }
    }
    let operation_dir = plan.quarantine_root.join(&plan.operation_id);
    if fs::symlink_metadata(&operation_dir).is_ok() {
        return Err(Error::Other(format!(
            "隔离操作目录已存在：{}",
            operation_dir.display()
        )));
    }

    // Snapshot all DB state needed for rollback before any file moves.
    let mut entries = Vec::with_capacity(total);
    let mut playlist_mapping: HashMap<String, String> = HashMap::new();
    for entry in &plan.entries {
        let track = db
            .get_track_by_path(&entry.remove)?
            .ok_or_else(|| Error::Other(format!("曲目已不在曲库中：{}", entry.remove)))?;
        if db.get_track_by_path(&entry.keeper)?.is_none() {
            return Err(Error::Other(format!(
                "保留文件已不在曲库中：{}",
                entry.keeper
            )));
        }
        let vocal: Option<SlimVocalSnapshot> = db.slim_vocal_snapshot(&entry.remove)?;
        playlist_mapping.insert(entry.remove.clone(), entry.keeper.clone());
        entries.push(SlimJournalEntry {
            remove_path: entry.remove.clone(),
            keeper_path: entry.keeper.clone(),
            quarantine_path: entry.quarantine_path.clone(),
            size: entry.size,
            remove_hash: entry.remove_hash.clone(),
            keeper_hash: entry.keeper_hash.clone(),
            state: "planned".into(),
            track,
            vocal,
        });
    }
    let playlists = db.slim_playlist_changes(&playlist_mapping)?;
    let player_queue = match player {
        Some(player) => Some(player.queue_snapshot()?),
        None => None,
    };
    let created_at = now_secs();
    let mut journal = SlimJournal {
        format: journal::SLIM_JOURNAL_FORMAT.into(),
        version: journal::SLIM_JOURNAL_VERSION,
        checksum: String::new(),
        id: plan.operation_id.clone(),
        created_at,
        updated_at: created_at,
        state: "applying".into(),
        phase: Some("prepared".into()),
        error: None,
        warnings: Vec::new(),
        entries,
        playlists,
        player_queue,
        bytes: total_bytes,
    };
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        return Err(Error::Other(format!("写入瘦身日志失败：{error}")));
    }
    if let Err(error) = fs::create_dir_all(&operation_dir) {
        let error = Error::Other(format!(
            "创建隔离目录失败 {}：{error}",
            operation_dir.display()
        ));
        journal.error = Some(error.to_string());
        return Err(apply_failure_rollback(
            paths, db, player, journal, job, error,
        ));
    }

    // Move files to quarantine, aborting and rolling back on error/cancel.
    let mut moved = 0usize;
    for index in 0..journal.entries.len() {
        if cancel() {
            let error = cancelled();
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
            return Err(rolled);
        }
        let entry = &journal.entries[index];
        progress(
            job,
            "apply",
            total,
            index,
            moved,
            Some(entry.remove_path.clone()),
        );
        let result = move_to_quarantine(
            Path::new(&entry.remove_path),
            Path::new(&entry.quarantine_path),
            &entry.remove_hash,
            entry.size,
            &cancel,
        );
        if let Err(error) = result {
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
            return Err(rolled);
        }
        journal.entries[index].state = "moved".into();
        moved += 1;
        progress(
            job,
            "apply",
            total,
            index + 1,
            moved,
            Some(journal.entries[index].quarantine_path.clone()),
        );
    }
    journal.phase = Some("files_moved".into());
    journal.updated_at = now_secs();
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        journal.error = Some(error.to_string());
        let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
        return Err(rolled);
    }

    // DB transaction: tombstones/revision, track_vocal snapshot deletion,
    // playlist remap and keepers preserved.
    let remove_paths: Vec<String> = journal
        .entries
        .iter()
        .map(|entry| entry.remove_path.clone())
        .collect();
    journal.phase = Some("db_applying".into());
    journal.updated_at = now_secs();
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        journal.error = Some(error.to_string());
        let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
        return Err(rolled);
    }
    if let Err(error) = db.slim_apply_db(&remove_paths, &journal.playlists) {
        journal.error = Some(error.to_string());
        let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
        return Err(rolled);
    }
    for entry in &mut journal.entries {
        entry.state = "db_done".into();
    }
    journal.phase = Some("db_applied".into());
    journal.updated_at = now_secs();
    let _ = write_journal(&paths.journal_dir, &journal);

    // Rewrite the stopped player queue/current track to keepers.

    if let Some(player) = player {
        let mut replacements: HashMap<String, Track> = HashMap::new();
        for entry in &journal.entries {
            let keeper = db
                .get_track_by_path(&entry.keeper_path)?
                .unwrap_or_else(|| entry.track.clone());
            replacements.insert(entry.remove_path.clone(), keeper);
        }
        if let Err(error) = player.slim_remap_removed(&replacements) {
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, Some(player), journal, job, error);
            return Err(rolled);
        }
    }
    journal.phase = Some("player_synced".into());
    journal.state = "applied".into();
    journal.updated_at = now_secs();
    journal.error = None;
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        journal.error = Some(error.to_string());
        return Err(apply_failure_rollback(
            paths, db, player, journal, job, error,
        ));
    }
    prune_journals(&paths.journal_dir);
    job.clear_analysis_result();
    progress(job, "applied", total, total, moved, None);
    Ok(())
}

pub(crate) fn rollback_journal(
    paths: &SlimPaths,
    db: &Db,
    player: Option<&Player>,
    journal: &mut SlimJournal,
    job: &SlimJob,
) -> Result<()> {
    if let Some(player) = player
        && player.state().status != PlaybackStatus::Stopped
    {
        return Err(Error::Other("请先停止播放再回滚曲库瘦身".into()));
    }
    let cancel = || job.is_cancelled();
    journal.state = "rolling_back".into();
    journal.phase = Some("rolling_back".into());
    journal.error = None;
    journal.updated_at = now_secs();
    write_journal(&paths.journal_dir, journal)?;
    let total = journal.entries.len();
    job.begin_operation("rollback", total, journal.bytes);

    let mut restored_pairs: Vec<(Track, Option<SlimVocalSnapshot>)> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    let mut moved = 0usize;
    for index in (0..journal.entries.len()).rev() {
        let entry_path = journal.entries[index].remove_path.clone();
        progress(
            job,
            "rollback",
            total,
            total.saturating_sub(index + 1),
            moved,
            Some(entry_path),
        );
        let (track, vocal) = {
            let entry = &journal.entries[index];
            (entry.track.clone(), entry.vocal.clone())
        };
        match restore_from_quarantine(
            Path::new(&journal.entries[index].remove_path),
            Path::new(&journal.entries[index].quarantine_path),
            &journal.entries[index].remove_hash,
            journal.entries[index].size,
            &cancel,
        ) {
            Ok(changed) => {
                if changed {
                    moved += 1;
                }
                journal.entries[index].state = "restored".into();
                restored_pairs.push((track, vocal));
            }
            Err(error) => {
                journal.entries[index].state = "conflict".into();
                journal.warnings.push(error.to_string());
                conflicts.push(error.to_string());
            }
        }
    }
    // Restore in original application order for readability.
    restored_pairs.reverse();

    let playlists: &[SlimPlaylistChange] = if conflicts.is_empty() {
        &journal.playlists
    } else {
        journal
            .warnings
            .push("存在文件回滚冲突，跳过歌单恢复以避免覆盖当前状态".into());
        &[]
    };
    if !restored_pairs.is_empty() || !playlists.is_empty() {
        let (_, warnings) = db.slim_restore_db(&restored_pairs, playlists)?;
        journal.warnings.extend(warnings);
    }
    if let Some(player) = player
        && let Some(snapshot) = &journal.player_queue
        && let Err(error) = player.restore_queue_snapshot(snapshot)
    {
        journal
            .warnings
            .push(format!("恢复播放器队列失败：{error}"));
    }

    journal.updated_at = now_secs();
    if conflicts.is_empty() {
        journal.state = "rolled_back".into();
        journal.phase = Some("rolled_back".into());
        journal.error = None;
        write_journal(&paths.journal_dir, journal)?;
        if let Some(parent) = journal
            .entries
            .first()
            .and_then(|entry| Path::new(&entry.quarantine_path).parent())
        {
            let _ = fs::remove_dir(parent);
        }
        prune_journals(&paths.journal_dir);
        job.clear_analysis_result();
        progress(job, "rolled_back", total, total, moved, None);
        Ok(())
    } else {
        let summary = format!(
            "回滚存在 {} 个冲突：{}",
            conflicts.len(),
            conflicts.join("；")
        );
        journal.error = Some(summary.clone());
        journal.state = "rolled_back".into();
        journal.phase = Some("rollback_conflict".into());
        let _ = write_journal(&paths.journal_dir, journal);
        Err(Error::Other(summary))
    }
}

pub(crate) fn run_rollback(
    paths: &SlimPaths,
    db: &Db,
    player: Option<&Player>,
    id: Option<String>,
    job: &SlimJob,
) -> Result<()> {
    let journals = scan_journals(&paths.journal_dir);
    let selected = match id {
        Some(id) => journals
            .iter()
            .find(|(_, journal)| {
                journal.id == id && (is_rollback_recoverable(journal) || journal.state == "applied")
            })
            .cloned(),
        None => journals
            .iter()
            .rev()
            .find(|(_, journal)| is_rollback_recoverable(journal) || journal.state == "applied")
            .cloned(),
    };
    let Some((_, mut journal)) = selected else {
        return Err(Error::Other("没有可回滚的曲库瘦身日志".into()));
    };
    rollback_journal(paths, db, player, &mut journal, job)
}

pub(crate) fn recover_interrupted(
    paths: &SlimPaths,
    db: &Db,
    player: Option<&Player>,
    job: &SlimJob,
) -> Vec<(String, String)> {
    let journals = scan_journals(&paths.journal_dir);
    let mut errors = Vec::new();
    for (_, mut journal) in journals.into_iter().rev() {
        if journal.state == "purging" {
            if let Err(error) = purge::resume_purge(paths, &mut journal, job) {
                errors.push((journal.id.clone(), error.to_string()));
            }
            continue;
        }
        if !is_rollback_recoverable(&journal) {
            continue;
        }
        if let Err(error) = rollback_journal(paths, db, player, &mut journal, job) {
            errors.push((journal.id.clone(), error.to_string()));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let index = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "v1vid-slim-apply-test-{name}-{}-{index}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cancellable_copy_cleans_temp_target_and_keeps_source() {
        let dir = temp_dir("copy-cancel");
        let source = dir.join("source.bin");
        let target = dir.join("target.bin");
        let bytes: Vec<u8> = (0..300_000usize).map(|index| (index % 251) as u8).collect();
        fs::write(&source, &bytes).unwrap();
        let cancel = || true;
        let error = copy_file_cancellable(&source, &target, "deadbeef", &cancel).unwrap_err();
        assert!(error.to_string().contains("取消"), "{error}");
        assert!(source.is_file());
        assert!(!target.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_rejects_modified_quarantine_and_removes_identical_duplicate() {
        let dir = temp_dir("restore-idempotent");
        let original = dir.join("original.bin");
        let quarantine = dir.join("quarantine.bin");
        let bytes = b"same audio bytes".to_vec();
        fs::write(&quarantine, &bytes).unwrap();
        let hash = path_hash(&quarantine).unwrap();
        let cancel = || false;

        // Both original and quarantine identical (interrupted cross-device copy):
        // quarantine copy is removed, original untouched.
        fs::write(&original, &bytes).unwrap();
        let changed =
            restore_from_quarantine(&original, &quarantine, &hash, bytes.len() as u64, &cancel)
                .unwrap();
        assert!(changed);
        assert!(original.is_file());
        assert!(!quarantine.exists());

        // Modified quarantine is rejected and preserved.
        fs::write(&quarantine, b"changed").unwrap();
        let error =
            restore_from_quarantine(&original, &quarantine, &hash, bytes.len() as u64, &cancel)
                .unwrap_err();
        assert!(error.to_string().contains("变化") || error.to_string().contains("不一致"));
        assert!(quarantine.is_file());
        assert_eq!(fs::read(&original).unwrap(), bytes);
        let _ = fs::remove_dir_all(&dir);
    }
}
