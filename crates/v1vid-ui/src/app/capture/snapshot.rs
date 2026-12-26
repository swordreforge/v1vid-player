//! Read-only snapshot of the parts of the v1vid data directory capture renders.

use std::error::Error;
use std::fs;
use std::path::Path;

fn copy_dir_all(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copies the small, read-only parts of an existing v1vid data directory into
/// the temporary capture tree: the database (with its WAL), config and the
/// stage scenes/shaders. The user's own files are never written to.
pub(super) fn snapshot_real_data(source: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    for name in [
        "library.db",
        "library.db-wal",
        "library.db-shm",
        "config.json",
    ] {
        let path = source.join(name);
        if path.is_file() {
            fs::copy(&path, destination.join(name))?;
        }
    }
    for name in ["scenes", "shaders"] {
        let path = source.join(name);
        if path.is_dir() {
            copy_dir_all(&path, &destination.join(name))?;
        }
    }
    Ok(())
}
