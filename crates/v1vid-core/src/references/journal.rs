//! Manifest before/after checkpoints for slim/organize journals and recovery.
//!
//! The checkpoint keeps exact bytes (or absence) and restores only the
//! manifest file atomically. Raw file moves/DB snapshots stay in the owning
//! operation journal; this type is deliberately serializable later when R2
//! R3 embed it.

// R2/R3 journal integration uses this staged checkpoint API.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use crate::error::Result;

use super::manifest::{
    MAX_MANIFEST_BYTES, read_manifest_raw, remove_manifest_file, write_manifest_bytes_atomic,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestCheckpoint {
    pub path: PathBuf,
    /// Exact bytes before the operation, or `None` when the file did not exist.
    pub before: Option<Vec<u8>>,
    /// Optional after-checkpoint recorded before commit (for audit/conflict
    /// checks); rollback restores `before`, not `after`.
    pub after: Option<Vec<u8>>,
}

impl ManifestCheckpoint {
    pub(crate) fn capture(path: &Path) -> Result<Self> {
        let before = read_manifest_raw(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            before,
            after: None,
        })
    }

    pub(crate) fn record_after(&mut self) -> Result<()> {
        self.after = read_manifest_raw(&self.path)?;
        Ok(())
    }

    pub(crate) fn restore(&self) -> Result<()> {
        match &self.before {
            Some(bytes) => {
                if bytes.len() > MAX_MANIFEST_BYTES {
                    return Err(crate::error::Error::Other(
                        "album reference checkpoint exceeds manifest size limit".into(),
                    ));
                }
                write_manifest_bytes_atomic(&self.path, bytes)
            }
            None => remove_manifest_file(&self.path),
        }
    }

    pub(crate) fn current_matches_before(&self) -> Result<bool> {
        Ok(read_manifest_raw(&self.path)? == self.before)
    }

    pub(crate) fn current_matches_after(&self) -> Result<bool> {
        Ok(read_manifest_raw(&self.path)? == self.after)
    }
}
