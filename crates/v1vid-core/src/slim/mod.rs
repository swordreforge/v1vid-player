//! User-initiated, read-only duplicate / same-recording analysis.
//!
//! Phase 1 never moves, rewrites or deletes files. It groups library rows by
//! strong content identity, decoded lossless PCM identity and metadata +
//! duration + local audio fingerprint evidence, then reports candidates with
//! deterministic keeper hints and conflicts for the user to review.

use std::path::PathBuf;

mod analysis;
mod apply;
mod cache;
mod evidence;
mod fingerprint;
mod hash;
pub(crate) mod identity;
mod job;
mod journal;
mod plan;
mod purge;
#[cfg(test)]
mod tests;

pub use job::SlimJob;

pub(crate) use evidence::parse_quality_preference;

/// Injectable path set for jobs/tests; production defaults use `paths::*`.
#[derive(Debug, Clone)]
pub(crate) struct SlimPaths {
    pub cache_dir: PathBuf,
    pub journal_dir: PathBuf,
    pub quarantine_root: PathBuf,
    pub organize_journal_dir: PathBuf,
    pub metadata_journal_dir: PathBuf,
}

impl SlimPaths {
    pub(crate) fn production() -> Self {
        Self {
            cache_dir: crate::paths::slim_cache_dir(),
            journal_dir: crate::paths::slim_journal_dir(),
            quarantine_root: crate::paths::slim_quarantine_dir(),
            organize_journal_dir: crate::paths::organize_journal_dir(),
            metadata_journal_dir: crate::paths::metadata_journal_dir(),
        }
    }
}

/// Progress update emitted by the background analysis worker.
#[derive(Debug, Clone)]
pub(crate) struct SlimProgress {
    pub stage: &'static str,
    pub total: usize,
    pub done: usize,
    pub current: Option<String>,
}
