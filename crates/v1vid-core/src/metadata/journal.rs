//! Persistent metadata-write journal: integrity-checked JSON with atomic
//! replacement, rollback data and crash recovery state.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::api::dto::{MetadataFailure, MetadataField, MetadataJournalSummary};
use crate::error::{Error, Result};
use crate::metadata::util::{atomic_write, hash_str, now_secs};

pub(crate) const JOURNAL_FORMAT: &str = "v1vid-metadata-journal";
pub(crate) const JOURNAL_VERSION: u32 = 1;
const JOURNAL_KEEP: usize = 50;

static JOURNAL_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JournalFieldChange {
    pub field: MetadataField,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_total: Option<String>,
    pub new: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MetadataJournalFile {
    pub path: String,
    /// `audio` or `sidecar`.
    pub kind: String,
    pub format: String,
    /// `planned`, `written`, `restored` or `skipped`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_mtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_mtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_hash: Option<String>,
    #[serde(default)]
    pub changes: Vec<JournalFieldChange>,
    #[serde(default)]
    pub cover_added: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_hash: Option<String>,
    /// Per-file failure/rollback error attribution, kept with the file entry
    /// so a partial apply remains auditable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MetadataJournal {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checksum: String,
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied`, `rolling_back` or `rolled_back`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default)]
    pub files: Vec<MetadataJournalFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl MetadataJournal {
    pub fn summary(&self) -> MetadataJournalSummary {
        let failures: Vec<MetadataFailure> = self
            .files
            .iter()
            .filter_map(|file| {
                file.error.as_ref().map(|error| MetadataFailure {
                    path: file.path.clone(),
                    error: error.clone(),
                })
            })
            .collect();
        MetadataJournalSummary {
            id: self.id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            state: self.state.clone(),
            files: self
                .files
                .iter()
                .filter(|file| file.kind == "audio")
                .count(),
            fields: self.files.iter().map(|file| file.changes.len()).sum(),
            covers: self
                .files
                .iter()
                .filter(|file| file.cover_added || file.kind == "sidecar")
                .count(),
            failed: failures.len(),
            failures,
            error: self.error.clone(),
        }
    }
}

fn checksum_for(journal: &MetadataJournal) -> Result<String> {
    let mut copy = journal.clone();
    copy.checksum.clear();
    let bytes = serde_json::to_vec(&copy)?;
    Ok(hash_str(&String::from_utf8_lossy(&bytes)))
}

fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(Error::Other("非法的元数据日志 id".into()));
    }
    Ok(())
}

pub(crate) fn journal_path(dir: &Path, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    Ok(dir.join(format!("{id}.json")))
}

pub(crate) fn new_journal_id(dir: &Path) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    loop {
        let seq = JOURNAL_COUNTER.fetch_add(1, Ordering::Relaxed);
        let id = format!("{millis}-{seq}");
        if let Ok(path) = journal_path(dir, &id)
            && !path.exists()
        {
            return id;
        }
    }
}

pub(crate) fn write_journal(dir: &Path, journal: &mut MetadataJournal) -> Result<()> {
    let path = journal_path(dir, &journal.id)?;
    fs::create_dir_all(dir).map_err(|error| {
        Error::Other(format!(
            "创建元数据日志目录失败（{}）：{error}",
            dir.display()
        ))
    })?;
    journal.format = JOURNAL_FORMAT.to_string();
    journal.version = JOURNAL_VERSION;
    journal.updated_at = now_secs();
    journal.checksum = checksum_for(journal).map_err(|error| {
        Error::Other(format!(
            "计算元数据日志校验和失败（{}）：{error}",
            path.display()
        ))
    })?;
    let bytes = serde_json::to_vec_pretty(journal).map_err(|error| {
        Error::Other(format!(
            "序列化元数据日志失败（{}）：{error}",
            path.display()
        ))
    })?;
    atomic_write(&path, &bytes)
        .map_err(|error| Error::Other(format!("写入元数据日志失败（{}）：{error}", path.display())))
}

pub(crate) fn load_journal(path: &Path) -> Result<MetadataJournal> {
    let bytes = fs::read(path).map_err(|error| {
        Error::Other(format!("读取元数据日志失败（{}）：{error}", path.display()))
    })?;
    let journal: MetadataJournal = serde_json::from_slice(&bytes).map_err(|error| {
        Error::Other(format!("元数据日志解析失败（{}）：{error}", path.display()))
    })?;
    if journal.format != JOURNAL_FORMAT {
        return Err(Error::Other(format!(
            "不支持的元数据日志格式（{}）：{}",
            path.display(),
            journal.format
        )));
    }
    if journal.version != JOURNAL_VERSION {
        return Err(Error::Other(format!(
            "不支持的元数据日志版本（{}）：{}",
            path.display(),
            journal.version
        )));
    }
    let expected = checksum_for(&journal)?;
    if journal.checksum != expected {
        return Err(Error::Other(format!(
            "元数据日志校验失败（{}，可能被篡改或损坏）",
            path.display()
        )));
    }
    Ok(journal)
}

pub(crate) fn journal_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension().and_then(|value| value.to_str()) == Some("json")
                && path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .is_none_or(|name| !name.starts_with('.'))
        })
        .collect();
    files.sort();
    files
}

/// Loads every journal; corrupt entries are returned as errors so callers can
/// surface them instead of silently pretending nothing is pending.
pub(crate) fn scan_journals(dir: &Path) -> Vec<(PathBuf, Result<MetadataJournal>)> {
    journal_files(dir)
        .into_iter()
        .map(|path| {
            let loaded = load_journal(&path);
            (path, loaded)
        })
        .collect()
}

pub(crate) type JournalList = Vec<(PathBuf, MetadataJournal)>;
pub(crate) type JournalErrors = Vec<(PathBuf, String)>;

/// Sorted valid journals plus any corruption errors.
pub(crate) fn valid_journals(dir: &Path) -> (JournalList, JournalErrors) {
    let mut valid = Vec::new();
    let mut errors = Vec::new();
    for (path, result) in scan_journals(dir) {
        match result {
            Ok(journal) => valid.push((path, journal)),
            Err(error) => errors.push((path, error.to_string())),
        }
    }
    valid.sort_by(|a, b| (a.1.created_at, &a.1.id).cmp(&(b.1.created_at, &b.1.id)));
    (valid, errors)
}

pub(crate) fn is_recoverable(journal: &MetadataJournal) -> bool {
    matches!(journal.state.as_str(), "applying" | "rolling_back")
}

fn archive_destination(archive_dir: &Path, source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("journal.json"));
    let direct = archive_dir.join(name);
    if !direct.exists() {
        return direct;
    }
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("journal");
    let mut suffix = 1usize;
    loop {
        let candidate = archive_dir.join(format!("{stem}-{suffix}.json"));
        if !candidate.exists() {
            return candidate;
        }
        suffix += 1;
    }
}

/// Moves settled `applied` metadata journals into `archive/` so they can no
/// longer be rolled back and no longer block slimming. Pending/corrupt journals
/// are refused; optionally restricted to one id.
pub(crate) fn archive_applied_journals(
    dir: &Path,
    requested_id: Option<&str>,
) -> Result<crate::api::dto::JournalArchiveResult> {
    let (journals, errors) = valid_journals(dir);
    if let Some((path, error)) = errors.first() {
        return Err(Error::Other(format!(
            "存在损坏的元数据日志，无法归档：{}：{error}",
            path.display()
        )));
    }
    let archive_dir = dir.join("archive");
    let selected: Vec<(PathBuf, String)> = match requested_id.map(str::trim) {
        Some("") => return Err(Error::Other("归档日志 id 不能为空".into())),
        Some(id) => {
            validate_id(id)?;
            let Some((path, journal)) = journals.iter().find(|(_, journal)| journal.id == id)
            else {
                return Err(Error::Other(format!("未找到元数据日志：{id}")));
            };
            if journal.state != "applied" {
                return Err(Error::Other(format!(
                    "元数据日志 {id} 当前状态 {} 不能归档（仅 applied）",
                    journal.state
                )));
            }
            vec![(path.clone(), journal.id.clone())]
        }
        None => {
            if let Some((_, pending)) = journals
                .iter()
                .find(|(_, journal)| matches!(journal.state.as_str(), "applying" | "rolling_back"))
            {
                return Err(Error::Other(format!(
                    "存在未完成的元数据日志 {}（{}），请先等待恢复/回滚完成后再归档",
                    pending.id, pending.state
                )));
            }
            journals
                .iter()
                .filter(|(_, journal)| journal.state == "applied")
                .map(|(path, journal)| (path.clone(), journal.id.clone()))
                .collect()
        }
    };
    if selected.is_empty() {
        return Ok(crate::api::dto::JournalArchiveResult {
            archived: Vec::new(),
            archive_dir: archive_dir.to_string_lossy().into_owned(),
        });
    }
    fs::create_dir_all(&archive_dir).map_err(|error| {
        Error::Other(format!(
            "创建元数据日志归档目录失败（{}）：{error}",
            archive_dir.display()
        ))
    })?;
    let mut archived = Vec::with_capacity(selected.len());
    for (path, id) in selected {
        let destination = archive_destination(&archive_dir, &path);
        fs::rename(&path, &destination).map_err(|error| {
            Error::Other(format!(
                "归档元数据日志失败（{} -> {}）：{error}",
                path.display(),
                destination.display()
            ))
        })?;
        archived.push(id);
    }
    let _ = crate::metadata::util::fsync_dir(dir);
    let _ = crate::metadata::util::fsync_dir(&archive_dir);
    Ok(crate::api::dto::JournalArchiveResult {
        archived,
        archive_dir: archive_dir.to_string_lossy().into_owned(),
    })
}

pub(crate) fn prune_journals(dir: &Path) {
    let (mut journals, _) = valid_journals(dir);
    if journals.len() <= JOURNAL_KEEP {
        return;
    }
    let mut removable: Vec<PathBuf> = journals
        .iter()
        .filter(|(_, journal)| !is_recoverable(journal))
        .map(|(path, _)| path.clone())
        .collect();
    let excess = journals.len().saturating_sub(JOURNAL_KEEP);
    journals.clear();
    removable.truncate(excess);
    for path in removable {
        let _ = fs::remove_file(path);
    }
}

pub(crate) fn temp_file_for(path: &Path, journal_id: &str, index: usize) -> PathBuf {
    crate::metadata::util::temp_sibling(path, &format!("{journal_id}-{index}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::dto::MetadataField;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "v1vid-metadata-journal-{}-{}-{}",
            std::process::id(),
            name,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_journal(id: &str) -> MetadataJournal {
        MetadataJournal {
            format: String::new(),
            version: 0,
            checksum: String::new(),
            id: id.into(),
            created_at: 1,
            updated_at: 1,
            state: "applied".into(),
            phase: Some("applied".into()),
            files: vec![MetadataJournalFile {
                path: "/music/song.flac".into(),
                kind: "audio".into(),
                format: "flac".into(),
                state: "written".into(),
                before_size: Some(1),
                before_mtime: Some(2),
                before_hash: Some("a".into()),
                after_size: Some(3),
                after_mtime: Some(4),
                after_hash: Some("b".into()),
                changes: vec![JournalFieldChange {
                    field: MetadataField::Title,
                    old: None,
                    old_total: None,
                    new: "Title".into(),
                    overwrite: false,
                }],
                cover_added: false,
                cover_hash: None,
                error: None,
                warnings: Vec::new(),
            }],
            error: None,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn journal_checksum_roundtrip_and_tamper_detection() {
        let dir = temp_dir("checksum");
        let mut journal = sample_journal("j1");
        write_journal(&dir, &mut journal).unwrap();
        let path = journal_path(&dir, "j1").unwrap();
        let loaded = load_journal(&path).unwrap();
        assert_eq!(loaded.format, JOURNAL_FORMAT);
        assert_eq!(loaded.version, JOURNAL_VERSION);
        assert_eq!(loaded.files.len(), 1);
        assert_eq!(loaded.summary().fields, 1);

        let text = fs::read_to_string(&path).unwrap();
        let tampered = text.replacen("\"Title\"", "\"Changed\"", 1);
        assert_ne!(text, tampered);
        fs::write(&path, tampered).unwrap();
        assert!(load_journal(&path).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pruning_keeps_recoverable_journals() {
        let dir = temp_dir("prune");
        let mut applying = sample_journal("applying");
        applying.state = "applying".into();
        write_journal(&dir, &mut applying).unwrap();
        for index in 0..55 {
            let id = format!("old-{index}");
            let mut journal = sample_journal(&id);
            journal.created_at = index as u64 + 1;
            write_journal(&dir, &mut journal).unwrap();
        }
        prune_journals(&dir);
        let (journals, errors) = valid_journals(&dir);
        assert!(errors.is_empty());
        assert!(journals.len() <= JOURNAL_KEEP + 1);
        assert!(journals.iter().any(|(_, journal)| journal.id == "applying"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn journal_path_rejects_traversal_ids() {
        let temp = std::env::temp_dir();
        assert!(journal_path(&temp, "../x").is_err());
        assert!(journal_path(&temp, "a/b").is_err());
        assert!(journal_path(&temp, "ok-id_1").is_ok());
    }

    #[test]
    fn corrupt_and_nonconforming_journals_are_reported_without_panicking() {
        let dir = temp_dir("corrupt-scan");
        let mut valid = sample_journal("valid");
        write_journal(&dir, &mut valid).unwrap();
        for (name, bytes) in [
            ("empty.json", b"".as_slice()),
            ("garbage.json", b"not json at all".as_slice()),
            ("wrong-format.json", br#"{"format":"other","version":1,"checksum":"x","id":"x","created_at":1,"updated_at":1,"state":"applied","files":[]}"#.as_slice()),
            ("truncated.json", br#"{"format":"v1vid-metadata-journal","version":1"#.as_slice()),
        ] {
            fs::write(dir.join(name), bytes).unwrap();
        }
        let (valid_journals, errors) = valid_journals(&dir);
        assert_eq!(valid_journals.len(), 1);
        assert_eq!(valid_journals[0].1.id, "valid");
        assert_eq!(errors.len(), 4);
        // Pruning must not delete corrupt evidence silently.
        prune_journals(&dir);
        for name in [
            "empty.json",
            "garbage.json",
            "wrong-format.json",
            "truncated.json",
        ] {
            assert!(dir.join(name).exists(), "{name} removed by prune");
        }
        // No hidden temp file is left after a journal write.
        assert!(
            fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().contains("tmp"))
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn archive_applied_metadata_journals_moves_only_applied_and_refuses_pending() {
        let dir = temp_dir("archive");
        let mut applied = sample_journal("applied");
        applied.state = "applied".into();
        write_journal(&dir, &mut applied).unwrap();
        let mut rolled = sample_journal("rolled");
        rolled.state = "rolled_back".into();
        write_journal(&dir, &mut rolled).unwrap();
        let mut pending = sample_journal("pending");
        pending.state = "applying".into();
        write_journal(&dir, &mut pending).unwrap();

        let error = archive_applied_journals(&dir, None).unwrap_err();
        assert!(error.to_string().contains("未完成"), "{error}");
        fs::remove_file(dir.join("pending.json")).unwrap();

        let result = archive_applied_journals(&dir, None).unwrap();
        assert_eq!(result.archived, ["applied"]);
        assert!(result.archive_dir.ends_with("archive"));
        assert!(!dir.join("applied.json").exists());
        assert!(dir.join("rolled.json").is_file());
        assert!(dir.join("archive/applied.json").is_file());
        let (journals, errors) = valid_journals(&dir);
        assert!(errors.is_empty());
        assert_eq!(journals.len(), 1);
        assert_eq!(journals[0].1.id, "rolled");

        assert!(archive_applied_journals(&dir, Some("rolled")).is_err());
        assert!(archive_applied_journals(&dir, Some("missing")).is_err());
        assert!(
            archive_applied_journals(&dir, None)
                .unwrap()
                .archived
                .is_empty()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
