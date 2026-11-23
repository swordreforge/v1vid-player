//! Shared helpers for the libFuzzer targets.
//!
//! Every decoder in `v1vid-core` opens a `&Path` (mmap or `File`), so the
//! targets materialise the fuzz input as a file with the extension the
//! dispatcher keys on. The path is fixed per process, which keeps the write
//! cheap and does not churn inodes.

use std::path::PathBuf;

pub fn temp_path(extension: &str) -> PathBuf {
    let dir = if std::path::Path::new("/dev/shm").is_dir() {
        PathBuf::from("/dev/shm")
    } else {
        std::env::temp_dir()
    };
    dir.join(format!(
        "v1vid-fuzz-{}.{extension}",
        std::process::id()
    ))
}

/// Writes `data` to the per-process file for `extension` and returns the path.
pub fn write_temp(extension: &str, data: &[u8]) -> PathBuf {
    let path = temp_path(extension);
    std::fs::write(&path, data).expect("write fuzz input");
    path
}
