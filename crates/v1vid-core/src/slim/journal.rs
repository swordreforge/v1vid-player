//! Slimming journal persistence, integrity checks, summaries and recovery scan.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::api::dto::SlimJournalSummary;
use crate::db::slim::{SlimPlaylistChange, SlimVocalSnapshot};
use crate::error::{Error, Result};
use crate::metadata::util::atomic_write;
use crate::model::Track;
use crate::player::PlayerQueueSnapshot;

use super::hash::sha256_str;

pub(crate) const SLIM_JOURNAL_FORMAT: &str = "v1vid-slim-journal";
pub(crate) const SLIM_JOURNAL_VERSION: u32 = 1;
const ROLLED_BACK_JOURNAL_KEEP: usize = 50;
const PURGED_JOURNAL_KEEP: usize = 50;
const MAX_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SlimJournalEntry {
    pub remove_path: String,
    pub keeper_path: String,
    pub quarantine_path: String,
    pub size: u64,
    pub remove_hash: String,
    pub keeper_hash: String,
    /// `planned`, `moved`, `db_done`, `restored`, `conflict`, `purged` or
    /// `failed`.
    #[serde(default)]
    pub state: String,
    /// Full track row captured before deletion, restored verbatim on rollback.
    pub track: Track,
    /// Exact `track_vocal` row (if any) before the FK cascade deleted it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocal: Option<SlimVocalSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SlimJournal {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub checksum: String,
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied`, `rolling_back`, `rolled_back`, `purging` or
    /// `purged`. `purged` records a permanently deleted quarantine and can no
    /// longer be rolled back.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub entries: Vec<SlimJournalEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playlists: Vec<SlimPlaylistChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_queue: Option<PlayerQueueSnapshot>,
    #[serde(default)]
    pub bytes: u64,
}

pub(crate) fn journal_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.json"))
}

fn journal_checksum(journal: &SlimJournal) -> Result<String> {
    let mut copy = journal.clone();
    copy.format = SLIM_JOURNAL_FORMAT.into();
    copy.version = SLIM_JOURNAL_VERSION;
    copy.checksum.clear();
    let bytes = serde_json::to_vec(&copy)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Other("slim journal is not UTF-8".into()))?;
    Ok(sha256_str(text))
}

pub(crate) fn write_journal(directory: &Path, journal: &SlimJournal) -> Result<()> {
    let mut normalized = journal.clone();
    normalized.format = SLIM_JOURNAL_FORMAT.into();
    normalized.version = SLIM_JOURNAL_VERSION;
    normalized.checksum = journal_checksum(&normalized)?;
    let bytes = serde_json::to_vec(&normalized)?;
    atomic_write(&journal_path(directory, &journal.id), &bytes)
}

pub(crate) fn load_journal(path: &Path) -> Result<SlimJournal> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > MAX_JOURNAL_BYTES {
        return Err(Error::Other(format!(
            "slim journal {}: 文件过大",
            path.display()
        )));
    }
    let bytes = fs::read(path)?;
    let journal: SlimJournal = serde_json::from_slice(&bytes)?;
    if journal.format != SLIM_JOURNAL_FORMAT {
        return Err(Error::Other(format!(
            "slim journal {}: 格式标识无效",
            path.display()
        )));
    }
    if journal.version != SLIM_JOURNAL_VERSION {
        return Err(Error::Other(format!(
            "slim journal {}: 不支持的版本 {}",
            path.display(),
            journal.version
        )));
    }
    if journal.checksum.is_empty() {
        return Err(Error::Other(format!(
            "slim journal {}: 缺少校验和",
            path.display()
        )));
    }
    let expected = journal_checksum(&journal)?;
    if expected != journal.checksum {
        return Err(Error::Other(format!(
            "slim journal {}: 校验和不匹配",
            path.display()
        )));
    }
    Ok(journal)
}

pub(crate) fn scan_journals(directory: &Path) -> Vec<(PathBuf, SlimJournal)> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut journals = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        match load_journal(&path) {
            Ok(journal) => journals.push((path, journal)),
            Err(error) => tracing::warn!("slim journal {}: {error}", path.display()),
        }
    }
    journals.sort_by(|left, right| {
        (left.1.created_at, left.1.id.as_str()).cmp(&(right.1.created_at, right.1.id.as_str()))
    });
    journals
}

pub(crate) fn summary(journal: &SlimJournal) -> SlimJournalSummary {
    let moved = journal
        .entries
        .iter()
        .filter(|entry| matches!(entry.state.as_str(), "moved" | "db_done"))
        .count();
    SlimJournalSummary {
        id: journal.id.clone(),
        state: journal.state.clone(),
        phase: journal.phase.clone(),
        created_at: journal.created_at,
        updated_at: journal.updated_at,
        files: journal.entries.len(),
        moved,
        bytes: journal.bytes,
        error: journal.error.clone(),
    }
}

pub(crate) fn journal_summaries(
    directory: &Path,
) -> (Option<SlimJournalSummary>, Option<SlimJournalSummary>) {
    let journals = scan_journals(directory);
    let last = journals.last().map(|(_, journal)| summary(journal));
    let rollback = journals
        .iter()
        .rev()
        .find(|(_, journal)| {
            matches!(
                journal.state.as_str(),
                "applied" | "applying" | "rolling_back"
            )
        })
        .map(|(_, journal)| summary(journal));
    (last, rollback)
}

pub(crate) fn is_rollback_recoverable(journal: &SlimJournal) -> bool {
    matches!(journal.state.as_str(), "applying" | "rolling_back")
}

pub(crate) fn is_purge_recoverable(journal: &SlimJournal) -> bool {
    journal.state == "purging"
}

pub(crate) fn is_recoverable(journal: &SlimJournal) -> bool {
    is_rollback_recoverable(journal) || is_purge_recoverable(journal)
}

pub(crate) fn new_journal_id(directory: &Path) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let base = format!("slim-{stamp}-{}", std::process::id());
    let mut id = base.clone();
    let mut suffix = 1usize;
    while journal_path(directory, &id).exists() {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

/// Keeps applied/applying/purging journals so quarantine files always retain
/// their rollback/purge record; only old rolled-back and purged journals are
/// pruned (each bounded independently).
pub(crate) fn prune_journals(directory: &Path) {
    let journals = scan_journals(directory);
    let rolled_back: Vec<(PathBuf, SlimJournal)> = journals
        .iter()
        .filter(|(_, journal)| journal.state == "rolled_back")
        .cloned()
        .collect();
    if rolled_back.len() > ROLLED_BACK_JOURNAL_KEEP {
        let remove = rolled_back.len() - ROLLED_BACK_JOURNAL_KEEP;
        for (path, _) in rolled_back.into_iter().take(remove) {
            let _ = fs::remove_file(path);
        }
    }
    let purged: Vec<(PathBuf, SlimJournal)> = journals
        .into_iter()
        .filter(|(_, journal)| journal.state == "purged")
        .collect();
    if purged.len() > PURGED_JOURNAL_KEEP {
        let remove = purged.len() - PURGED_JOURNAL_KEEP;
        for (path, _) in purged.into_iter().take(remove) {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}
