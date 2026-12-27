//! Advisory local fingerprint cache.
//!
//! Cache files live under `cache_dir/slim/fingerprints/` and are keyed by the
//! algorithm version + path, with size/mtime stored inside and rechecked on
//! load. Cache hits only skip recomputation; analysis results remain advisory
//! and a future apply step must still verify file state / CAS.
//! Cache I/O failures are ignored so a read-only analysis never fails because
//! of an unwritable cache directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::metadata::util::atomic_write;

use super::fingerprint::{AudioFingerprint, FINGERPRINT_RATE, FingerprintFrame};
use super::hash::{FileVersion, sha256_str};

const CACHE_MAGIC: &[u8; 8] = b"V1SLIMFP";
const CACHE_VERSION: u32 = 1;
const MAX_CACHE_FRAMES: u64 = 2_000_000;
/// Keep the advisory cache bounded so read-only analysis cannot grow it
/// without limit; pruning only touches `*.bin` inside our own cache directory.
const MAX_CACHE_FILES: usize = 20_000;
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;

fn cache_path(cache_dir: &Path, path: &str) -> PathBuf {
    let key = sha256_str(&format!("{CACHE_VERSION}\0{path}"));
    cache_dir.join(format!("{key}.bin"))
}

fn push_u32(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(buffer: &mut Vec<u8>, value: u64) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(buffer: &mut Vec<u8>, value: f32) {
    push_u32(buffer, value.to_bits());
}

fn push_modified(buffer: &mut Vec<u8>, modified: Option<SystemTime>) {
    match modified {
        None => {
            buffer.push(0);
            push_u64(buffer, 0);
            push_u32(buffer, 0);
        }
        Some(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => {
                buffer.push(1);
                push_u64(buffer, duration.as_secs());
                push_u32(buffer, duration.subsec_nanos());
            }
            Err(error) => {
                let duration = error.duration();
                buffer.push(2);
                push_u64(buffer, duration.as_secs());
                push_u32(buffer, duration.subsec_nanos());
            }
        },
    }
}

fn take<'a>(data: &'a [u8], cursor: &mut usize, len: usize) -> Option<&'a [u8]> {
    let end = cursor.checked_add(len)?;
    if end > data.len() {
        return None;
    }
    let slice = &data[*cursor..end];
    *cursor = end;
    Some(slice)
}

fn read_u32(data: &[u8], cursor: &mut usize) -> Option<u32> {
    let bytes = take(data, cursor, 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn read_u64(data: &[u8], cursor: &mut usize) -> Option<u64> {
    let bytes = take(data, cursor, 8)?;
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}

fn read_f32(data: &[u8], cursor: &mut usize) -> Option<f32> {
    Some(f32::from_bits(read_u32(data, cursor)?))
}

fn read_modified(data: &[u8], cursor: &mut usize) -> Option<Option<SystemTime>> {
    let tag = *take(data, cursor, 1)?.first()?;
    let secs = read_u64(data, cursor)?;
    let nanos = read_u32(data, cursor)?;
    if nanos >= 1_000_000_000 {
        return None;
    }
    match tag {
        0 => Some(None),
        1 => UNIX_EPOCH.checked_add(Duration::new(secs, nanos)).map(Some),
        2 => UNIX_EPOCH.checked_sub(Duration::new(secs, nanos)).map(Some),
        _ => None,
    }
}

/// Loads a cached fingerprint only when algorithm version, path, size and
/// mtime all match. Any corrupt/incompatible cache file is treated as a miss.
pub(crate) fn load(
    cache_dir: &Path,
    path: &str,
    expected: &FileVersion,
) -> Option<AudioFingerprint> {
    let data = fs::read(cache_path(cache_dir, path)).ok()?;
    let mut cursor = 0usize;
    if take(&data, &mut cursor, CACHE_MAGIC.len())? != CACHE_MAGIC {
        return None;
    }
    if read_u32(&data, &mut cursor)? != CACHE_VERSION {
        return None;
    }
    let path_len = read_u32(&data, &mut cursor)? as usize;
    let cached_path = std::str::from_utf8(take(&data, &mut cursor, path_len)?).ok()?;
    if cached_path != path {
        return None;
    }
    if read_u64(&data, &mut cursor)? != expected.size {
        return None;
    }
    if read_modified(&data, &mut cursor)? != expected.modified {
        return None;
    }
    let rate = read_u32(&data, &mut cursor)?;
    if rate != FINGERPRINT_RATE {
        return None;
    }
    let spectral_tag = *take(&data, &mut cursor, 1)?.first()?;
    let spectral_ceiling_khz = match spectral_tag {
        0 => None,
        1 => {
            let value = read_f32(&data, &mut cursor)?;
            if !value.is_finite() || value <= 0.0 {
                return None;
            }
            Some(value)
        }
        _ => return None,
    };
    let frame_count = read_u64(&data, &mut cursor)?;
    if frame_count > MAX_CACHE_FRAMES {
        return None;
    }
    let frame_bytes = usize::try_from(frame_count.checked_mul(8)?).ok()?;
    let raw_frames = take(&data, &mut cursor, frame_bytes)?;
    if cursor != data.len() {
        return None;
    }
    let mut frames = Vec::with_capacity(frame_bytes / 8);
    for chunk in raw_frames.as_chunks::<8>().0 {
        let bits = u32::from_le_bytes(chunk[..4].try_into().ok()?);
        let log_power = f32::from_bits(u32::from_le_bytes(chunk[4..].try_into().ok()?));
        if !log_power.is_finite() {
            return None;
        }
        frames.push(FingerprintFrame { bits, log_power });
    }
    let mut fingerprint = AudioFingerprint::new(frames, rate);
    fingerprint.spectral_ceiling_khz = spectral_ceiling_khz;
    Some(fingerprint)
}

/// Stores a fingerprint atomically. Failures are ignored: the cache is an
/// optional acceleration and must never turn a read-only analysis into an error.
pub(crate) fn store(
    cache_dir: &Path,
    path: &str,
    version: &FileVersion,
    fingerprint: &AudioFingerprint,
) {
    let frame_count = fingerprint.frames.len() as u64;
    if frame_count > MAX_CACHE_FRAMES {
        return;
    }
    let path_bytes = path.as_bytes();
    let Ok(path_len) = u32::try_from(path_bytes.len()) else {
        return;
    };
    let mut data = Vec::with_capacity(
        CACHE_MAGIC.len()
            + 4
            + 4
            + path_bytes.len()
            + 8
            + 13
            + 4
            + 5
            + 8
            + fingerprint.frames.len() * 8,
    );
    data.extend_from_slice(CACHE_MAGIC);
    push_u32(&mut data, CACHE_VERSION);
    push_u32(&mut data, path_len);
    data.extend_from_slice(path_bytes);
    push_u64(&mut data, version.size);
    push_modified(&mut data, version.modified);
    push_u32(&mut data, fingerprint.rate);
    match fingerprint.spectral_ceiling_khz {
        Some(value) if value.is_finite() && value > 0.0 => {
            data.push(1);
            push_f32(&mut data, value);
        }
        _ => data.push(0),
    }
    push_u64(&mut data, frame_count);
    for frame in &fingerprint.frames {
        push_u32(&mut data, frame.bits);
        push_f32(&mut data, frame.log_power);
    }
    let target = cache_path(cache_dir, path);
    if let Err(error) = atomic_write(&target, &data) {
        tracing::debug!("slim fingerprint cache write {}: {error}", target.display());
    }
}

/// Drops the oldest cache files when the cache exceeds the count/byte budget.
/// Cache corruption or concurrent external changes are harmless; errors are
/// ignored and never affect analysis output.
pub(crate) fn prune(cache_dir: &Path) {
    prune_with_limits(cache_dir, MAX_CACHE_FILES, MAX_CACHE_BYTES);
}

fn prune_with_limits(cache_dir: &Path, max_files: usize, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total_bytes = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("bin") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        let size = metadata.len();
        total_bytes = total_bytes.saturating_add(size);
        files.push((modified, size, path));
    }
    if files.len() <= max_files && total_bytes <= max_bytes {
        return;
    }
    files.sort_by(|first, second| first.0.cmp(&second.0).then_with(|| first.2.cmp(&second.2)));
    let mut remaining_files = files.len();
    for (_, size, path) in files {
        if remaining_files <= max_files && total_bytes <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            remaining_files = remaining_files.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    fn temp_cache_dir(name: &str) -> PathBuf {
        let index = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "v1vid-slim-cache-test-{name}-{}-{index}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prune_respects_count_limit_and_leaves_other_files() {
        let dir = temp_cache_dir("prune-count");
        let other = dir.join("keep.txt");
        fs::write(&other, b"not cache").unwrap();
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for index in 0..5u64 {
            let path = dir.join(format!("{index}.bin"));
            let modified = base + Duration::from_secs(index);
            fs::write(&path, format!("cache-{index}")).unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(modified).unwrap();
        }
        prune_with_limits(&dir, 2, 1_000_000);
        assert!(other.is_file());
        let remaining: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().to_string_lossy().into_owned();
                name.ends_with(".bin").then_some(name)
            })
            .collect();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().any(|name| name == "3.bin"));
        assert!(remaining.iter().any(|name| name == "4.bin"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_respects_byte_limit() {
        let dir = temp_cache_dir("prune-bytes");
        for index in 0..3u64 {
            let path = dir.join(format!("{index}.bin"));
            fs::write(&path, vec![b'x'; 10]).unwrap();
            let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + index);
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(modified).unwrap();
        }
        prune_with_limits(&dir, 100, 15);
        let remaining = fs::read_dir(&dir).unwrap().count();
        assert_eq!(remaining, 1);
        assert!(dir.join("2.bin").is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}
