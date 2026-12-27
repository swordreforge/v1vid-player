//! Quarantine moves, apply, rollback and crash recovery for library slimming.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::db::Db;
use crate::db::TrackReferenceRow;
use crate::db::slim::{
    SlimPlaylistChange, SlimPreserveDb, SlimRepointDb, SlimRestoreEntry, SlimRestorePreserve,
    SlimVocalSnapshot,
};
use crate::error::{Error, Result};
use crate::model::{PlaybackStatus, Track};
use crate::player::Player;
use crate::references::ReferenceState;
use crate::references::manifest::{
    read_manifest_raw, remove_manifest_file, write_manifest_bytes_atomic,
};

use super::SlimPaths;
use super::hash::sha256_file;
use super::job::SlimJob;
use super::journal::{
    self, SlimJournal, SlimJournalEntry, SlimJournalManifest, SlimJournalPreserve,
    SlimJournalRepoint, is_rollback_recoverable, now_secs, prune_journals, scan_journals,
    write_journal,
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

/// Builds the virtual `tracks` row written when a removed file is preserved
/// as an album reference. Display metadata comes from the removed-duration
/// snapshot; technical fields refresh from the keeper; the row itself stores
/// no reference columns (`track_refs` owns runtime state).
pub(crate) fn build_virtual_track(original: &Track, keeper: &Track) -> Track {
    let mut virtual_track = original.clone();
    virtual_track.id = 0;
    virtual_track.duration_ms = keeper.duration_ms;
    virtual_track.bitrate = keeper.bitrate;
    virtual_track.sample_rate = keeper.sample_rate;
    virtual_track.channels = keeper.channels;
    virtual_track.codec = keeper.codec.clone();
    virtual_track.replaygain_track_gain = None;
    virtual_track.replaygain_track_peak = None;
    virtual_track.replaygain_album_gain = None;
    virtual_track.replaygain_album_peak = None;
    virtual_track.lufs = None;
    virtual_track.lufs_peak = None;
    virtual_track.album_lufs = None;
    virtual_track.album_lufs_peak = None;
    virtual_track.size = 0;
    virtual_track.mtime = 0;
    virtual_track.media_path = None;
    virtual_track.reference = None;
    virtual_track.cue_start_ms = None;
    virtual_track.cue_end_ms = None;
    virtual_track
}

fn restore_manifest_checkpoint(
    path: &str,
    before: &Option<Vec<u8>>,
    after: &Option<Vec<u8>>,
    cancel: &dyn Fn() -> bool,
) -> Result<()> {
    let manifest_path = Path::new(path);
    let current = read_manifest_raw(manifest_path)?;
    if current == *before {
        return Ok(());
    }
    if current != *after {
        return Err(Error::Other(format!(
            "专辑引用清单已被外部修改或损坏，保留现场：{path}"
        )));
    }
    if cancel() {
        return Err(cancelled());
    }
    match before {
        Some(bytes) => write_manifest_bytes_atomic(manifest_path, bytes)?,
        None => remove_manifest_file(manifest_path)?,
    }
    Ok(())
}

fn manifest_conflict(
    journal: &mut SlimJournal,
    conflicts: &mut Vec<String>,
    path: &str,
    detail: String,
) {
    let message = format!("专辑引用清单回滚冲突 {path}：{detail}");
    journal.warnings.push(message.clone());
    conflicts.push(message);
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
    let mut preserve_db: Vec<SlimPreserveDb> = Vec::new();
    let mut playlist_mapping: HashMap<String, String> = HashMap::new();
    let created_at = now_secs();
    for entry in &plan.entries {
        let track = db
            .get_track_by_path(&entry.remove)?
            .ok_or_else(|| Error::Other(format!("曲目已不在曲库中：{}", entry.remove)))?;
        let keeper_track = db
            .get_track_by_path(&entry.keeper)?
            .ok_or_else(|| Error::Other(format!("保留文件已不在曲库中：{}", entry.keeper)))?;
        if track.is_reference() || keeper_track.is_reference() {
            return Err(Error::Other(format!(
                "专辑引用曲目不能参与移出：{}",
                entry.remove
            )));
        }
        let vocal: Option<SlimVocalSnapshot> = db.slim_vocal_snapshot(&entry.remove)?;
        let mut journal_preserve = None;
        if let Some(preserve) = &entry.preserve {
            let virtual_track = build_virtual_track(&track, &keeper_track);
            let timestamp = created_at as i64;
            let reference_row = TrackReferenceRow {
                id: preserve.reference_id.clone(),
                virtual_path: entry.remove.clone(),
                album_manifest: preserve.manifest_path.to_string_lossy().into_owned(),
                album_dir: preserve.album_dir.to_string_lossy().into_owned(),
                keeper_path: preserve.keeper_path.clone(),
                keeper_size: keeper_track.size,
                keeper_mtime: keeper_track.mtime,
                identity: preserve.reference.identity,
                state: ReferenceState::Active,
                invalid_code: None,
                invalid_detail: None,
                checked_at: timestamp,
                created_at: timestamp,
                updated_at: timestamp,
            };
            journal_preserve = Some(SlimJournalPreserve {
                manifest_path: preserve.manifest_path.to_string_lossy().into_owned(),
                reference_id: preserve.reference_id.clone(),
                virtual_path: entry.remove.clone(),
                keeper_path: preserve.keeper_path.clone(),
                manifest_keeper: preserve.reference.keeper.clone(),
                virtual_track: virtual_track.clone(),
            });
            preserve_db.push(SlimPreserveDb {
                original: track.clone(),
                virtual_track,
                reference: reference_row,
            });
        } else {
            playlist_mapping.insert(entry.remove.clone(), entry.keeper.clone());
        }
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
            preserve: journal_preserve,
        });
    }
    let playlists = db.slim_playlist_changes(&playlist_mapping)?;
    let player_queue = match player {
        Some(player) => Some(player.queue_snapshot()?),
        None => None,
    };
    let manifests: Vec<SlimJournalManifest> = plan
        .manifests
        .iter()
        .map(|manifest| SlimJournalManifest {
            path: manifest.path.to_string_lossy().into_owned(),
            before: manifest.before.clone(),
            after: Some(manifest.after.clone()),
            state: "planned".into(),
        })
        .collect();
    let repoints: Vec<SlimJournalRepoint> = plan
        .repoints
        .iter()
        .map(|repoint| SlimJournalRepoint {
            manifest_path: repoint.manifest_path.to_string_lossy().into_owned(),
            reference_id: repoint.reference_id.clone(),
            old_keeper: repoint.old_keeper.clone(),
            new_keeper: repoint.new_keeper.clone(),
        })
        .collect();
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
        manifests,
        repoints,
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

    // Album reference manifests are written atomically before DB conversion;
    // the journal holds exact before/after bytes so rollback/recovery can
    // restore or delete them without parsing.
    journal.phase = Some("manifests_writing".into());
    journal.updated_at = now_secs();
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        journal.error = Some(error.to_string());
        let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
        return Err(rolled);
    }
    for index in 0..journal.manifests.len() {
        if cancel() {
            let error = cancelled();
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
            return Err(rolled);
        }
        let manifest_path = journal.manifests[index].path.clone();
        let expected_before = journal.manifests[index].before.clone();
        let Some(after) = journal.manifests[index].after.clone() else {
            let error = Error::Other(format!("引用清单缺少写入目标：{manifest_path}"));
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
            return Err(rolled);
        };
        let current = match read_manifest_raw(Path::new(&manifest_path)) {
            Ok(value) => value,
            Err(error) => {
                journal.error = Some(error.to_string());
                let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
                return Err(rolled);
            }
        };
        if current != expected_before {
            let error = Error::Other(format!(
                "专辑引用清单在计划后发生变化，请重新生成计划：{manifest_path}"
            ));
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
            return Err(rolled);
        }
        if let Err(error) = write_manifest_bytes_atomic(Path::new(&manifest_path), &after) {
            journal.error = Some(error.to_string());
            let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
            return Err(rolled);
        }
        journal.manifests[index].state = "written".into();
    }
    journal.phase = Some("manifests_written".into());
    journal.updated_at = now_secs();
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        journal.error = Some(error.to_string());
        let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
        return Err(rolled);
    }

    // DB transaction: tombstones/revision for removed entries, playlist remap,
    // preserved tracks converted to virtual rows + track_refs, keeper repoints,
    // and track_vocal snapshot deletion.
    let delete_paths: Vec<String> = journal
        .entries
        .iter()
        .filter(|entry| entry.preserve.is_none())
        .map(|entry| entry.remove_path.clone())
        .collect();
    let repoint_db: Vec<SlimRepointDb> = journal
        .repoints
        .iter()
        .map(|repoint| SlimRepointDb {
            reference_id: repoint.reference_id.clone(),
            old_keeper: repoint.old_keeper.clone(),
            new_keeper: repoint.new_keeper.clone(),
        })
        .collect();
    journal.phase = Some("db_applying".into());
    journal.updated_at = now_secs();
    if let Err(error) = write_journal(&paths.journal_dir, &journal) {
        journal.error = Some(error.to_string());
        let rolled = apply_failure_rollback(paths, db, player, journal, job, error);
        return Err(rolled);
    }
    if let Err(error) =
        db.slim_apply_db(&delete_paths, &journal.playlists, &preserve_db, &repoint_db)
    {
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
            if entry.preserve.is_some() {
                // Preserved reference keeps its stable virtual path; playback
                // resolves through the reference keeper in R3.
                continue;
            }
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

    #[derive(Clone, PartialEq, Eq)]
    enum ManifestRollbackState {
        AlreadyRestored,
        Restore,
        Conflict,
    }

    let mut manifest_states: HashMap<String, ManifestRollbackState> = HashMap::new();
    for manifest in &journal.manifests {
        let state = match read_manifest_raw(Path::new(&manifest.path)) {
            Ok(current) if current == manifest.before => ManifestRollbackState::AlreadyRestored,
            Ok(current) if current == manifest.after => ManifestRollbackState::Restore,
            Ok(_) => ManifestRollbackState::Conflict,
            Err(_) => ManifestRollbackState::Conflict,
        };
        manifest_states.insert(manifest.path.clone(), state);
    }

    let mut restored_pairs: Vec<SlimRestoreEntry> = Vec::new();
    let mut file_conflict_paths: HashSet<String> = HashSet::new();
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
            Some(entry_path.clone()),
        );
        let preserved_manifest = journal.entries[index]
            .preserve
            .as_ref()
            .map(|preserve| preserve.manifest_path.clone());
        if let Some(manifest_path) = preserved_manifest
            && manifest_states.get(&manifest_path) == Some(&ManifestRollbackState::Conflict)
        {
            journal.entries[index].state = "conflict".into();
            file_conflict_paths.insert(entry_path);
            continue;
        }
        let (track, vocal, preserve) = {
            let entry = &journal.entries[index];
            (
                entry.track.clone(),
                entry.vocal.clone(),
                entry.preserve.as_ref().map(|preserve| SlimRestorePreserve {
                    reference_id: preserve.reference_id.clone(),
                    virtual_track: preserve.virtual_track.clone(),
                }),
            )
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
                restored_pairs.push(SlimRestoreEntry {
                    track,
                    vocal,
                    preserve,
                });
            }
            Err(error) => {
                journal.entries[index].state = "conflict".into();
                journal.warnings.push(error.to_string());
                conflicts.push(error.to_string());
                file_conflict_paths.insert(entry_path);
            }
        }
    }
    // Restore in original application order for readability.
    restored_pairs.reverse();

    for index in 0..journal.manifests.len() {
        let manifest_path = journal.manifests[index].path.clone();
        let mut state = manifest_states
            .get(&manifest_path)
            .cloned()
            .unwrap_or(ManifestRollbackState::Conflict);
        if state == ManifestRollbackState::Restore {
            let dragged_conflict = journal.entries.iter().any(|entry| {
                file_conflict_paths.contains(&entry.remove_path)
                    && (entry
                        .preserve
                        .as_ref()
                        .is_some_and(|preserve| preserve.manifest_path == manifest_path)
                        || journal.repoints.iter().any(|repoint| {
                            repoint.manifest_path == manifest_path
                                && repoint.old_keeper == entry.remove_path
                        }))
            });
            if dragged_conflict {
                state = ManifestRollbackState::Conflict;
            } else {
                let before = journal.manifests[index].before.clone();
                let after = journal.manifests[index].after.clone();
                if restore_manifest_checkpoint(&manifest_path, &before, &after, &cancel).is_err() {
                    state = ManifestRollbackState::Conflict;
                }
            }
            manifest_states.insert(manifest_path.clone(), state.clone());
        }
        match state {
            ManifestRollbackState::AlreadyRestored | ManifestRollbackState::Restore => {
                journal.manifests[index].state = "restored".into();
            }
            ManifestRollbackState::Conflict => {
                journal.manifests[index].state = "conflict".into();
                let detail = if file_conflict_paths.is_empty() {
                    "清单已被外部修改、损坏或无法恢复".to_string()
                } else {
                    "清单关联文件回滚冲突或清单无法恢复".to_string()
                };
                manifest_conflict(journal, &mut conflicts, &manifest_path, detail);
            }
        }
    }

    // Entries whose preserve manifest could not be restored must not have
    // their DB rows reverted to physical tracks while the manifest still
    // declares the virtual entry.
    restored_pairs.retain(|entry| {
        let Some(preserve) = &entry.preserve else {
            return true;
        };
        let manifest_path = journal
            .entries
            .iter()
            .find(|item| item.remove_path == entry.track.path)
            .and_then(|item| item.preserve.as_ref())
            .map(|preserve| preserve.manifest_path.as_str());
        let _ = preserve;
        manifest_path
            .is_some_and(|path| manifest_states.get(path) != Some(&ManifestRollbackState::Conflict))
    });

    let repoint_reverts: Vec<SlimRepointDb> = journal
        .repoints
        .iter()
        .filter(|repoint| {
            manifest_states.get(&repoint.manifest_path) != Some(&ManifestRollbackState::Conflict)
        })
        .map(|repoint| SlimRepointDb {
            reference_id: repoint.reference_id.clone(),
            old_keeper: repoint.old_keeper.clone(),
            new_keeper: repoint.new_keeper.clone(),
        })
        .collect();

    let playlists: &[SlimPlaylistChange] = if conflicts.is_empty() {
        &journal.playlists
    } else {
        journal
            .warnings
            .push("存在文件/清单回滚冲突，跳过歌单恢复以避免覆盖当前状态".into());
        &[]
    };
    if !restored_pairs.is_empty() || !playlists.is_empty() || !repoint_reverts.is_empty() {
        let (_, warnings) = db.slim_restore_db(&restored_pairs, playlists, &repoint_reverts)?;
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
