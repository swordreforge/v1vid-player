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
/// v2 records album-reference manifest checkpoints/repoints; v1 journals from
/// before album references remain loadable and roll back normally.
pub(crate) const SLIM_JOURNAL_VERSION: u32 = 2;
const SLIM_JOURNAL_MIN_VERSION: u32 = 1;
const ROLLED_BACK_JOURNAL_KEEP: usize = 50;
const PURGED_JOURNAL_KEEP: usize = 50;
const MAX_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;

mod hex_option {
    use serde::{Deserialize, Deserializer, Serializer};

    fn encode(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut output = String::with_capacity(bytes.len() * 2);
        for &byte in bytes {
            output.push(HEX[(byte >> 4) as usize] as char);
            output.push(HEX[(byte & 0x0f) as usize] as char);
        }
        output
    }

    fn decode(text: &str) -> Result<Vec<u8>, String> {
        if text.len() % 2 != 0 {
            return Err("odd hex length".into());
        }
        let bytes = text.as_bytes();
        let mut output = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.as_chunks::<2>().0 {
            let high = (pair[0] as char)
                .to_digit(16)
                .ok_or_else(|| "invalid hex digit".to_string())?;
            let low = (pair[1] as char)
                .to_digit(16)
                .ok_or_else(|| "invalid hex digit".to_string())?;
            output.push(((high << 4) | low) as u8);
        }
        Ok(output)
    }

    pub(super) fn serialize<S>(value: &Option<Vec<u8>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(bytes) => serializer.serialize_some(&encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Option::<String>::deserialize(deserializer)?;
        value
            .map(|text| decode(&text).map_err(serde::de::Error::custom))
            .transpose()
    }
}

/// Manifest checkpoint on disk: exact bytes before/after and restore state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SlimJournalManifest {
    pub path: String,
    #[serde(default, with = "hex_option")]
    pub before: Option<Vec<u8>>,
    #[serde(default, with = "hex_option")]
    pub after: Option<Vec<u8>>,
    /// `planned`, `written`, `restored` or `conflict`.
    #[serde(default)]
    pub state: String,
}

/// Journal record for one preserved removed file converted to a virtual row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SlimJournalPreserve {
    pub manifest_path: String,
    pub reference_id: String,
    pub virtual_path: String,
    pub keeper_path: String,
    pub manifest_keeper: String,
    /// Virtual `tracks` row written by apply (no `reference` field; state is
    /// stored in `track_refs`). Used to detect external edits on rollback.
    pub virtual_track: Track,
}

/// Journal record for repointing an existing reference to an alternative
/// keeper in the same plan; rollback restores the old keeper path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SlimJournalRepoint {
    pub manifest_path: String,
    pub reference_id: String,
    pub old_keeper: String,
    pub new_keeper: String,
}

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
    /// Present when this entry opts into preserving an album reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserve: Option<SlimJournalPreserve>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manifests: Vec<SlimJournalManifest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repoints: Vec<SlimJournalRepoint>,
}

pub(crate) fn journal_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.json"))
}

fn journal_checksum(journal: &SlimJournal, version: u32) -> Result<String> {
    let mut copy = journal.clone();
    copy.format = SLIM_JOURNAL_FORMAT.into();
    copy.version = version;
    copy.checksum.clear();
    let bytes = serde_json::to_vec(&copy)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Other("slim journal is not UTF-8".into()))?;
    Ok(sha256_str(text))
}

#[cfg(test)]
pub(crate) fn legacy_v1_checksum_for_test(journal: &SlimJournal) -> Result<String> {
    journal_checksum(journal, 1)
}

pub(crate) fn write_journal(directory: &Path, journal: &SlimJournal) -> Result<()> {
    let mut normalized = journal.clone();
    normalized.format = SLIM_JOURNAL_FORMAT.into();
    normalized.version = SLIM_JOURNAL_VERSION;
    normalized.checksum = journal_checksum(&normalized, SLIM_JOURNAL_VERSION)?;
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
    let mut journal: SlimJournal = serde_json::from_slice(&bytes)?;
    if journal.format != SLIM_JOURNAL_FORMAT {
        return Err(Error::Other(format!(
            "slim journal {}: 格式标识无效",
            path.display()
        )));
    }
    if !(SLIM_JOURNAL_MIN_VERSION..=SLIM_JOURNAL_VERSION).contains(&journal.version) {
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
    let expected = journal_checksum(&journal, journal.version)?;
    if expected != journal.checksum {
        return Err(Error::Other(format!(
            "slim journal {}: 校验和不匹配",
            path.display()
        )));
    }
    // v1 journals have no manifest/repoint fields; the serde defaults above
    // already represent that state, and rollback treats empty manifests as a
    // no-op. Normalize the in-memory version to the current writer version.
    journal.version = SLIM_JOURNAL_VERSION;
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
