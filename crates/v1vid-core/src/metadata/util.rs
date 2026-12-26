//! Small shared helpers for metadata caching, hashing and atomic writes.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::Result;

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn mix_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

fn finish_hash(hash: u64) -> String {
    format!("{hash:016x}")
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    mix_bytes(&mut hash, bytes);
    finish_hash(hash)
}

pub fn hash_str(text: &str) -> String {
    hash_bytes(text.as_bytes())
}

pub fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = 0xcbf29ce484222325u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        mix_bytes(&mut hash, &buffer[..read]);
    }
    Ok(finish_hash(hash))
}

pub fn fsync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let file = File::open(dir)?;
        file.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Writes `bytes` to a sibling temp file, fsyncs and renames over `path`.
/// Used for cache/journal JSON where replacing the old copy is intended.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let temp = parent.join(format!(".{name}.{}.v1vid-meta-tmp", std::process::id()));
    let _ = fs::remove_file(&temp);
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    let result = replace_file(&temp, path);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    fsync_dir(parent)?;
    Ok(())
}

/// Copies source to `temp`, preserving the source permission bits, creates it
/// exclusively, fsyncs, and returns the temp path.
pub fn copy_to_temp(source: &Path, temp: &Path) -> Result<()> {
    let _ = fs::remove_file(temp);
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(temp)?;
    std::io::copy(&mut input, &mut output)?;
    if let Ok(metadata) = fs::metadata(source) {
        let _ = fs::set_permissions(temp, metadata.permissions());
    }
    output.sync_all()?;
    Ok(())
}

/// Replaces `target` with `temp` on the same filesystem.
///
/// On Unix `rename` replaces atomically. On Windows `std::fs::rename` refuses
/// an existing destination, so remove-then-rename is used as the fallback;
/// the temp file is complete and fsynced before this step.
pub fn replace_file(temp: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fs::rename(temp, target)
    }
    #[cfg(not(unix))]
    {
        if target.exists() {
            fs::remove_file(target)?;
        }
        fs::rename(temp, target)
    }
}

pub fn temp_sibling(target: &Path, suffix: &str) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let stem = target
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    match target.extension().and_then(|value| value.to_str()) {
        Some(extension) if !extension.is_empty() => {
            parent.join(format!(".{stem}.v1vid-meta-{suffix}.{extension}"))
        }
        _ => parent.join(format!(".{stem}.v1vid-meta-{suffix}.tmp")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_bytes_matches_hash_file_across_chunk_boundaries() {
        let base = std::env::temp_dir().join(format!(
            "v1vid-hash-consistency-{}-{}",
            std::process::id(),
            now_secs()
        ));
        fs::create_dir_all(&base).unwrap();
        let path = base.join("large.bin");
        for len in [
            0usize,
            1,
            64 * 1024 - 1,
            64 * 1024,
            64 * 1024 + 1,
            150 * 1024,
        ] {
            let bytes: Vec<u8> = (0..len).map(|index| (index % 251) as u8).collect();
            fs::write(&path, &bytes).unwrap();
            assert_eq!(hash_bytes(&bytes), hash_file(&path).unwrap(), "len {len}");
        }
        let _ = fs::remove_dir_all(&base);
    }
}
