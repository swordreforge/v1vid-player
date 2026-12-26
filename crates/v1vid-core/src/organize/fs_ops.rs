//! Filesystem helpers shared by organizer planning, apply and rollback.

use super::*;

pub(super) fn file_mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

pub(super) fn extension_is(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
}

pub(super) fn same_file(left: &Path, right: &Path) -> bool {
    let left = fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

pub(super) fn containing_root<'a>(source: &Path, roots: &'a [PathBuf]) -> Option<&'a PathBuf> {
    roots
        .iter()
        .filter(|root| source.starts_with(root))
        .max_by_key(|root| root.components().count())
}

pub(super) fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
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

pub(super) fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub(super) fn path_within_os_limit(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().count() < 259
    }
    #[cfg(not(windows))]
    {
        path.as_os_str().as_encoded_bytes().len() < 4096
    }
}

pub(super) fn find_cue_sheets(source: &Path) -> Vec<PathBuf> {
    let Some(parent) = source.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut sheets = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !extension_is(&path, "cue") {
            continue;
        }
        let Ok(Some(sheet)) = cue::load(&path) else {
            continue;
        };
        let Some(file) = sheet.spans() else {
            continue;
        };
        let Some(media) = cue::resolve_media(&path, &file.name) else {
            continue;
        };
        if same_file(&media, source) {
            sheets.push(path);
        }
    }
    sheets.sort();
    sheets
}

pub(super) fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

pub(super) fn path_stamp(path: &Path) -> (Option<u64>, Option<i64>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (None, None);
    };
    let size = if meta.is_file() {
        Some(meta.len())
    } else if meta.is_dir() {
        Some(0)
    } else {
        None
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64);
    (size, mtime)
}

pub(super) fn hash_file_bytes(bytes: &[u8], hash: &mut u64) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

pub(super) fn file_content_hash(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)
        .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", path.display())))?;
    let mut hash = 0xcbf29ce484222325u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", path.display())))?;
        if read == 0 {
            break;
        }
        hash_file_bytes(&buffer[..read], &mut hash);
    }
    Ok(format!("{hash:016x}"))
}

pub(super) fn remove_empty_dir_tree(directory: &Path) -> bool {
    let mut stack = vec![(directory.to_path_buf(), false)];
    let mut root_removed = false;
    while let Some((current, expanded)) = stack.pop() {
        if expanded {
            let removed = fs::remove_dir(&current).is_ok();
            if current == directory {
                root_removed = removed;
            }
            continue;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            if current == directory {
                return false;
            }
            continue;
        };
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&path)
                && meta.is_dir()
            {
                children.push(path);
            }
        }
        stack.push((current, true));
        for child in children {
            stack.push((child, false));
        }
    }
    root_removed
}

#[cfg(unix)]
pub(super) fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(directory) = fs::File::open(parent)
    {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
pub(super) fn sync_parent_dir(_path: &Path) {}

pub(super) fn copy_symlink(source: &Path, target: &Path) -> Result<()> {
    let link = fs::read_link(source)
        .map_err(|error| Error::Other(format!("读取符号链接失败 {}: {error}", source.display())))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&link, target).map_err(|error| {
            Error::Other(format!(
                "复制符号链接失败 {} -> {}: {error}",
                source.display(),
                target.display()
            ))
        })?;
    }
    #[cfg(windows)]
    {
        let is_dir = fs::metadata(source)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        let result = if is_dir {
            std::os::windows::fs::symlink_dir(&link, target)
        } else {
            std::os::windows::fs::symlink_file(&link, target)
        };
        result.map_err(|error| {
            Error::Other(format!(
                "复制符号链接失败 {} -> {}: {error}",
                source.display(),
                target.display()
            ))
        })?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, target, link);
        return Err(Error::Other(format!(
            "当前平台不支持复制符号链接：{}",
            source.display()
        )));
    }
    Ok(())
}

pub(super) fn copy_to_new_file(source: &Path, target: &Path) -> Result<()> {
    let mut input = fs::File::open(source)
        .map_err(|error| Error::Other(format!("打开源文件失败 {}: {error}", source.display())))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| Error::Other(format!("创建目标文件失败 {}: {error}", target.display())))?;
    let result = (|| -> std::io::Result<()> {
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()
    })();
    drop(output);
    if let Err(error) = result {
        let _ = fs::remove_file(target);
        return Err(Error::Other(format!(
            "复制失败 {} -> {}: {error}",
            source.display(),
            target.display()
        )));
    }
    if let Ok(meta) = fs::metadata(source) {
        let _ = fs::set_permissions(target, meta.permissions());
    }
    Ok(())
}

pub(super) fn copy_file(source: &Path, target: &Path) -> Result<()> {
    if path_exists(target) {
        return Err(Error::Other(format!(
            "复制失败：目标已存在：{}",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", parent.display())))?;
    }
    let temp = temp_sibling(target);
    clear_temp(&temp)?;
    if let Err(error) = copy_to_new_file(source, &temp) {
        let _ = clear_temp(&temp);
        return Err(error);
    }
    if let Err(error) = rename_no_replace(&temp, target) {
        let _ = clear_temp(&temp);
        return Err(Error::Other(format!(
            "复制失败 {} -> {}: {error}",
            source.display(),
            target.display()
        )));
    }
    sync_parent_dir(target);
    Ok(())
}

pub(super) fn copy_dir_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)
        .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", target.display())))?;
    let mut stack = vec![(source.to_path_buf(), target.to_path_buf())];
    while let Some((from_dir, to_dir)) = stack.pop() {
        let entries = fs::read_dir(&from_dir).map_err(|error| {
            Error::Other(format!("读取目录失败 {}: {error}", from_dir.display()))
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                Error::Other(format!("读取目录项失败 {}: {error}", from_dir.display()))
            })?;
            let from = entry.path();
            let to = to_dir.join(entry.file_name());
            let meta = fs::symlink_metadata(&from).map_err(|error| {
                Error::Other(format!("读取元数据失败 {}: {error}", from.display()))
            })?;
            if meta.file_type().is_symlink() {
                copy_symlink(&from, &to)?;
            } else if meta.is_dir() {
                fs::create_dir_all(&to).map_err(|error| {
                    Error::Other(format!("创建目录失败 {}: {error}", to.display()))
                })?;
                stack.push((from, to));
            } else if meta.is_file() {
                copy_to_new_file(&from, &to)?;
            } else {
                return Err(Error::Other(format!(
                    "不支持的特殊文件，无法跨设备复制：{}",
                    from.display()
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn temp_sibling(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("move");
    target.with_file_name(format!(".{name}.v1vid-tmp"))
}

pub(super) fn clear_temp(temp: &Path) -> Result<()> {
    match fs::symlink_metadata(temp) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(temp)
            .map_err(|error| Error::Other(format!("清理临时目录失败 {}: {error}", temp.display()))),
        Ok(_) => fs::remove_file(temp)
            .map_err(|error| Error::Other(format!("清理临时文件失败 {}: {error}", temp.display()))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Other(format!(
            "检查临时路径失败 {}: {error}",
            temp.display()
        ))),
    }
}

pub(super) fn remove_path(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn rename_no_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let src = CString::new(source.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidInput, "source path contains NUL"))?;
    let dst = CString::new(target.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidInput, "target path contains NUL"))?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOSYS) | Some(libc::EINVAL)
    ) {
        if path_exists(target) {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "target exists",
            ));
        }
        return fs::rename(source, target);
    }
    Err(error)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn rename_no_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    if path_exists(target) {
        return Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "target exists",
        ));
    }
    fs::rename(source, target)
}

pub(super) fn move_file(source: &Path, target: &Path) -> Result<()> {
    if path_exists(target) {
        return Err(Error::Other(format!(
            "移动失败：目标已存在：{}",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", parent.display())))?;
    }
    let meta = fs::symlink_metadata(source)
        .map_err(|error| Error::Other(format!("读取源路径失败 {}: {error}", source.display())))?;
    match rename_no_replace(source, target) {
        Ok(()) => {
            sync_parent_dir(target);
            sync_parent_dir(source);
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let temp = temp_sibling(target);
            clear_temp(&temp)?;
            let copy_result = if meta.file_type().is_symlink() {
                copy_symlink(source, &temp)
            } else if meta.is_dir() {
                copy_dir_tree(source, &temp)
            } else if meta.is_file() {
                copy_to_new_file(source, &temp)
            } else {
                Err(Error::Other(format!(
                    "不支持的源文件类型：{}",
                    source.display()
                )))
            };
            if let Err(error) = copy_result {
                let _ = clear_temp(&temp);
                return Err(error);
            }
            if let Err(error) = rename_no_replace(&temp, target) {
                let _ = clear_temp(&temp);
                return Err(Error::Other(format!(
                    "移动失败 {} -> {}: {error}",
                    source.display(),
                    target.display()
                )));
            }
            sync_parent_dir(target);
            let remove_result = if meta.is_dir() {
                fs::remove_dir_all(source)
            } else {
                fs::remove_file(source)
            };
            if let Err(error) = remove_result {
                // The source is intact. Try to remove the just-created target
                // so we do not leave both copies and block recovery.
                return Err(match remove_path(target) {
                    Ok(()) => {
                        sync_parent_dir(target);
                        Error::Other(format!(
                            "删除源路径失败 {}: {error}；已撤销目标副本",
                            source.display()
                        ))
                    }
                    Err(undo_error) => Error::Other(format!(
                        "删除源路径失败 {}: {error}；且撤销目标 {} 失败：{undo_error}",
                        source.display(),
                        target.display()
                    )),
                });
            }
            sync_parent_dir(source);
            Ok(())
        }
        Err(error) => Err(Error::Other(format!(
            "移动失败 {} -> {}: {error}",
            source.display(),
            target.display()
        ))),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn available_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let ancestor = nearest_existing_ancestor(path)?;
    let text = CString::new(ancestor.as_os_str().as_bytes()).ok()?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(text.as_ptr(), &mut stats) };
    (result == 0).then_some(stats.f_bavail.saturating_mul(stats.f_frsize))
}

#[cfg(windows)]
pub(super) fn available_space(path: &Path) -> Option<u64> {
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
pub(super) fn available_space(_path: &Path) -> Option<u64> {
    None
}

pub(super) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(super) fn files_identical(left: &Path, right: &Path) -> Result<bool> {
    let left_meta = fs::metadata(left)
        .map_err(|error| Error::Other(format!("读取文件元数据失败 {}: {error}", left.display())))?;
    let right_meta = fs::metadata(right).map_err(|error| {
        Error::Other(format!("读取文件元数据失败 {}: {error}", right.display()))
    })?;
    if left_meta.len() != right_meta.len() {
        return Ok(false);
    }
    let mut left_file = fs::File::open(left)
        .map_err(|error| Error::Other(format!("打开文件失败 {}: {error}", left.display())))?;
    let mut right_file = fs::File::open(right)
        .map_err(|error| Error::Other(format!("打开文件失败 {}: {error}", right.display())))?;
    let mut left_buf = [0u8; 64 * 1024];
    let mut right_buf = [0u8; 64 * 1024];
    loop {
        let left_read = left_file
            .read(&mut left_buf)
            .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", left.display())))?;
        let right_read = right_file
            .read(&mut right_buf)
            .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", right.display())))?;
        if left_read != right_read {
            return Ok(false);
        }
        if left_read == 0 {
            return Ok(true);
        }
        if left_buf[..left_read] != right_buf[..right_read] {
            return Ok(false);
        }
    }
}

pub(super) fn dirs_identical(left: &Path, right: &Path) -> Result<bool> {
    let read_names = |directory: &Path| -> Result<Vec<(std::ffi::OsString, PathBuf)>> {
        let entries = fs::read_dir(directory).map_err(|error| {
            Error::Other(format!("读取目录失败 {}: {error}", directory.display()))
        })?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| {
                Error::Other(format!("读取目录项失败 {}: {error}", directory.display()))
            })?;
            names.push((entry.file_name(), entry.path()));
        }
        names.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(names)
    };
    let left_entries = read_names(left)?;
    let right_entries = read_names(right)?;
    if left_entries.len() != right_entries.len() {
        return Ok(false);
    }
    for ((left_name, left_path), (right_name, right_path)) in
        left_entries.iter().zip(right_entries.iter())
    {
        if left_name != right_name || !paths_identical(left_path, right_path)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn paths_identical(left: &Path, right: &Path) -> Result<bool> {
    let left_meta = fs::symlink_metadata(left)
        .map_err(|error| Error::Other(format!("读取路径失败 {}: {error}", left.display())))?;
    let right_meta = fs::symlink_metadata(right)
        .map_err(|error| Error::Other(format!("读取路径失败 {}: {error}", right.display())))?;
    if left_meta.file_type().is_symlink() || right_meta.file_type().is_symlink() {
        if !(left_meta.file_type().is_symlink() && right_meta.file_type().is_symlink()) {
            return Ok(false);
        }
        let left_link = fs::read_link(left).map_err(|error| {
            Error::Other(format!("读取符号链接失败 {}: {error}", left.display()))
        })?;
        let right_link = fs::read_link(right).map_err(|error| {
            Error::Other(format!("读取符号链接失败 {}: {error}", right.display()))
        })?;
        return Ok(left_link == right_link);
    }
    if left_meta.is_dir() && right_meta.is_dir() {
        dirs_identical(left, right)
    } else if left_meta.is_file() && right_meta.is_file() {
        files_identical(left, right)
    } else {
        Ok(false)
    }
}
